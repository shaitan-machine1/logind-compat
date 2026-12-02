# Upstream elogind input

`upstream.lock` pins the upstream tag object and peeled commit. The stock
Artix binary reference is separately pinned in `tests/abi/`.

## Redistribution audit

The upstream-only Artix build traced the C and header inputs of the two DSOs
with Ninja's dependency list. The bulk of the client input is
LGPL-2.1-or-later (including legacy `LGPL-2.1+` and equivalent prose notices);
`utf8.c` permits LGPL-2.0 or later. Use LGPL-2.1 §3 for the corresponding copy
incorporated into the combined DSO. Patch `0004` updates the audited files'
license notices while preserving copyright and attribution text. It applies
only to the hybrid source snapshot, not the upstream or NSS source tree.
The identified exceptions are upstream Linux UAPI headers carrying the Linux
syscall exception; MIT `sparse-endian.h`; CC0 SipHash; and the public-domain
SHA1, MurmurHash2 and `musl_missing.h`. Preserve those notices rather than
mechanically converting the entire checkout. The stock header family contains
LGPL notices. The separate NSS build is not part of the Rust combination.

Before publishing a combined binary, re-run the audit on the final built
inputs (including generated source and Rust dependencies), check the patch
covers the applicable incorporated copy, and verify that the
corresponding-source delivery, package metadata, separate NSS and public
headers, and redistribution alongside stock consumers meet their respective
terms. The upstream-only audit is not that final release review.
