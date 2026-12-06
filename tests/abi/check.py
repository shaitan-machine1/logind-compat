#!/usr/bin/env python3
"""Compare a staged libelogind SDK against the pinned Artix archive."""

import argparse
import difflib
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile


def output(*args):
    return subprocess.check_output(args, text=True, env={**os.environ, 'LC_ALL': 'C'})


def symbols(path, undefined=False):
    for line in output('readelf', '--wide', '--dyn-syms', path).splitlines():
        fields = line.split()
        if len(fields) < 8 or not fields[0].rstrip(':').isdecimal():
            continue
        _, _, size, kind, binding, visibility, section, name, *_ = fields
        if (section == 'UND') != undefined or binding == 'LOCAL':
            continue
        yield name, kind, binding, visibility, int(size) if kind in ('OBJECT', 'TLS') else None


def elf(path):
    header = output('readelf', '-Wh', path)
    identity = [line.strip() for line in header.splitlines()
                if line.strip().startswith(('Class:', 'Data:', 'Machine:'))]
    dynamic = output('readelf', '-Wd', path)
    entries = re.findall(r'\((SONAME|NEEDED|RPATH|RUNPATH)\).*?\[(.*?)\]', dynamic)
    versions = {}
    for line in output('readelf', '-WV', path).splitlines():
        match = re.search(r'Flags: (\S+).*? Name: (\S+)', line)
        if 'Rev:' in line and match:
            flags, name = match.groups()
            versions[name] = [flags]
        parent = re.search(r'Parent \d+: (\S+)', line)
        if parent:
            versions[name].append(parent[1])
    return {
        'identity': identity,
        'soname': [value for tag, value in entries if tag == 'SONAME'],
        'needed': sorted(value for tag, value in entries if tag == 'NEEDED'),
        'search_paths': [row for row in entries if row[0] in ('RPATH', 'RUNPATH')],
        'exports': sorted(symbols(path)),
        'versions': versions,
    }


def development_bytes(path):
    data = path.read_bytes()
    if path.suffix != '.h':
        return data
    # Normalize only the known license changes in the initial SPDX tag and
    # license block; compare the declarations, macros and all other text.
    data = data.replace(b'/* SPDX-License-Identifier: LGPL-2.1-or-later */\n',
                        b'/* SPDX-License-Identifier: GPL-3.0-only */\n', 1)
    begin = data.find(b'/***\n')
    end = data.find(b'***/', begin)
    if begin != -1 and end != -1 and b'GNU Lesser General Public License' in data[begin:end]:
        notice = data[begin:end].replace(b'GNU Lesser General Public License',
                                         b'GNU General Public License')
        notice = notice.replace(b'either version 2.1 of the License, or\n'
                                b'  (at your option) any later version.',
                                b'version 3 of the License.')
        notice = notice.replace(b'See the GNU\n  Lesser General Public License',
                                b'See the GNU\n  General Public License')
        data = data[:begin] + notice + data[end:]
    return data


def sdk(root):
    lib = root / 'usr/lib'
    result = {name: elf(lib / name) for name in ('libelogind.so.0', 'libnss_elogind.so.2')}
    if not (lib / 'libelogind.so').samefile(lib / 'libelogind.so.0'):
        raise ValueError('development linker name must select the same DSO')
    files = list((root / 'usr/include').rglob('*.h')) + [lib / 'pkgconfig/libelogind.pc']
    result['development'] = {str(path.relative_to(root)): hashlib.sha256(development_bytes(path)).hexdigest()
                             for path in sorted(files)}
    return result


def smoke(root, work):
    source = work / 'smoke.c'
    source.write_text('''#include <dlfcn.h>
#include <nss.h>
#include <pwd.h>
#include <stdlib.h>
#include <systemd/sd-bus.h>
#include <systemd/sd-id128.h>
#include <systemd/sd-login.h>
int main(int argc, char **argv) {
    sd_id128_t id;
    sd_bus *bus = NULL;
    (void) sd_get_sessions(NULL);
    if (sd_id128_randomize(&id) < 0 || sd_bus_new(&bus) < 0)
        return 1;
    sd_bus_unref(bus);

    /* Open the exact NSS module without consulting or editing nsswitch.conf. */
    if (argc != 2)
        return 2;
    void *nss = dlopen(argv[1], RTLD_NOW | RTLD_LOCAL);
    if (!nss)
        return 3;
    nss_getpwnam_r *lookup = dlsym(nss, "_nss_elogind_getpwnam_r");
    struct passwd pwd;
    char buffer[1024];
    int error = 0;
    /* An invalid name is rejected before any user database lookup. */
    if (!lookup || lookup("", &pwd, buffer, sizeof(buffer), &error) != NSS_STATUS_NOTFOUND)
        return 4;
    return dlclose(nss) != 0;
}
''')
    env = {**os.environ, 'PKG_CONFIG_SYSROOT_DIR': str(root),
           'PKG_CONFIG_LIBDIR': str(root / 'usr/lib/pkgconfig')}
    flags = subprocess.check_output(['pkg-config', '--cflags', '--libs', 'libelogind'],
                                    env=env, text=True).split()
    exe = work / 'smoke'
    subprocess.run([os.environ.get('CC', 'cc'), '-Wall', '-Werror', source, '-o', exe,
                    *flags, '-ldl'], check=True)
    env = {**os.environ, 'LD_LIBRARY_PATH': str(root / 'usr/lib'), 'LD_BIND_NOW': '1'}
    subprocess.run([exe, root / 'usr/lib/libnss_elogind.so.2'], env=env, check=True)


def consumers(paths):
    for path in sorted(set(paths)):
        versions = output('readelf', '-WV', path)
        if not re.search(r'File: libelogind\.so\.0\b', versions):
            continue
        indices = set()
        active = False
        for line in versions.splitlines():
            dep = re.search(r'\bFile: (\S+)', line)
            if dep:
                active = dep[1] == 'libelogind.so.0'
            elif active and (index := re.search(r'\bVersion: (\d+)', line)):
                indices.add(index[1])
        imports = []
        for line in output('readelf', '--wide', '--dyn-syms', path).splitlines():
            match = re.search(r'\bUND\s+(\S+)\s+\((\d+)\)\s*$', line)
            if match and match[2] in indices:
                imports.append(match[1])
        print(f'{path}: {len(imports)} imports')
        for name in sorted(imports):
            print(f'  {name}')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('archive', type=Path)
    parser.add_argument('stage', nargs='?', type=Path)
    parser.add_argument('--allow-needed', action='append', default=[],
                        help='explicitly allow an additional DT_NEEDED in the hybrid DSO')
    parser.add_argument('--consumers', type=Path, nargs='*', default=[])
    parser.add_argument('--smoke', action='store_true')
    args = parser.parse_args()
    lock = json.loads(Path(__file__).with_name('artix-x86_64.json').read_text())
    if hashlib.sha256(args.archive.read_bytes()).hexdigest() != lock['sha256']:
        parser.error('archive digest does not match the stock Artix lock')
    with tempfile.TemporaryDirectory(prefix='elogind-abi-') as tmp:
        work = Path(tmp)
        stock = work / 'stock'
        stock.mkdir()
        subprocess.run(['bsdtar', '-xf', args.archive, '-C', stock], check=True)
        expected = sdk(stock)
        if args.smoke:
            smoke(stock, work)
        if args.stage is None:
            print(json.dumps(expected, indent=2, sort_keys=True))
        else:
            actual = sdk(args.stage)
            hybrid = actual['libelogind.so.0']
            for dependency in args.allow_needed:
                if dependency in hybrid['needed'] and dependency != 'libsystemd.so.0':
                    hybrid['needed'].remove(dependency)
            if expected != actual:
                left, right = (json.dumps(s, indent=2, sort_keys=True).splitlines(True)
                               for s in (expected, actual))
                sys.stderr.writelines(difflib.unified_diff(left, right, 'Artix', 'staged SDK'))
                return 1
            if args.smoke:
                smoke(args.stage.resolve(), work)
            print('ELF ABI and development files match stock Artix (header license notices normalized)')
        consumers(args.consumers)
    return 0


if __name__ == '__main__':
    sys.exit(main())
