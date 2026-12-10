#!/bin/sh
# Build into a new private directory supplied by the developer. Pin the
# resulting pair in the trusted launch configuration before opening its pipes.
set -eu
if [ "$#" != 2 ]; then
  echo "usage: build-debug.sh /path/to/libHexagonComputerUse.dylib new-output-directory" >&2
  exit 2
fi
source_dir=$(CDPATH='' cd -- "$(dirname "$0")" && pwd)
umask 077
mkdir "$2"
out=$(CDPATH='' cd -- "$2" && pwd -P)
cp "$1" "$out/libHexagonComputerUse.dylib"
/usr/bin/xcrun clang -Wall -Wextra -Werror -fobjc-arc -mmacosx-version-min=15.0 \
  "$source_dir/host.m" -framework AppKit -framework CoreFoundation \
  -L"$out" -lHexagonComputerUse -Wl,-rpath,@executable_path -o "$out/hexagon-computer-worker"
(cd "$out" && /usr/bin/codesign --verify --strict hexagon-computer-worker && \
  /usr/bin/codesign --verify --strict libHexagonComputerUse.dylib && \
  /usr/bin/shasum -a 256 hexagon-computer-worker libHexagonComputerUse.dylib)
