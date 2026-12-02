#!/usr/bin/bash
# SPDX-License-Identifier: GPL-3.0-only
# Invoked as the disposable tester's shell (login), or as its SSH command.
printf 'sglogin-observer %s %s\n' "${XDG_SESSION_ID:-missing}" "${XDG_SESSION_CLASS:-absent}"
IFS= read -r line && [[ $line == close ]]
