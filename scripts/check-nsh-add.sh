#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."

root=$PWD
app=$(mktemp -d)
trap 'rm -rf "$app"' EXIT
cd "$app"
echo '{ "name": "consumer", "id": "dev.supernsh.consumer", "entry": "App.tsx" }' > nsh.json
cat > App.tsx <<'TSX'
import { mount, Text } from "nsh";
import { GPU, GPUBuffer, GPUBufferUsage } from "nsh-webgpu";

const label = `${typeof GPU}:${typeof GPUBuffer}:${GPUBufferUsage.MAP_READ}`;

mount(() => <Text>{label}</Text>);
TSX
nsh init .
nsh add --path "$root"
nsh check
nsh build
grep -rq 'MAP_READ' .nsh/types/nsh-webgpu
sed -i.bak 's/GPUBuffer/GPUBufferr/g' App.tsx
if nsh check > check.log 2>&1; then echo "nsh check accepted a misspelled import" >&2; exit 1; fi
grep -q "GPUBufferr" check.log
