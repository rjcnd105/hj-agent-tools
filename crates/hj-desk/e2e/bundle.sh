#!/bin/sh
# Builds build/HjDesk.app for the e2e desktop engine, which launches only app
# bundles. Its own bundle id keeps it apart from the installed app.
# PROFILE=release for a release build.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
exec sh "$here/../bundle.sh" "$here/build/HjDesk.app" dev.hj.desk.e2e
