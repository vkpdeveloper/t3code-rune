#!/usr/bin/env bash
# Build the server in a disposable checkout. Only its runtime goes in the package.
set -euo pipefail
root=$(cd "$(dirname "$0")/.." && pwd)
pin=$(cat "$root/scripts/server-rev")
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
cd "$work"
git init -q source
cd source
git config core.longpaths true
git remote add origin https://github.com/vkpdeveloper/t3code.git
git sparse-checkout set apps packages scripts patches oxlint-plugin-t3code infra/task-cache
git fetch --depth=1 --filter=blob:none origin "$pin"
git checkout --quiet --detach FETCH_HEAD
[[ $(git rev-parse HEAD) == "$pin" ]]
# Default groups on in the bundled server. Saved settings and managed policy still take precedence.
git apply --unidiff-zero <<'PATCH'
--- a/packages/contracts/src/settings.ts
+++ b/packages/contracts/src/settings.ts
@@ -1729 +1729 @@
-  threadGroupsEnabled: Schema.Boolean.pipe(Schema.withDecodingDefault(Effect.succeed(false))),
+  threadGroupsEnabled: Schema.Boolean.pipe(Schema.withDecodingDefault(Effect.succeed(true))),
PATCH
# Changes the pinned commit does not have yet. Remove each once the pin includes it.
git apply "$root"/scripts/server-patches/*.patch
# Neither a local desktop session nor its relay configuration belongs in the bundle.
while read -r key; do unset "$key"; done < <(compgen -e | grep -E '^(T3CODE_|T3_|VITE_|EXPO_PUBLIC_)' || true)
if [[ ${TARGET_PLATFORM:-} == win32 && $(node -p process.platform) != win32 ]]; then
  # The Windows server ships the Windows build of the same Node.
  node=node-$(node -p process.version)-win-x64
  url=https://nodejs.org/dist/$(node -p process.version)
  curl -fsSL --retry 3 -o "$work/$node.zip" "$url/$node.zip"
  curl -fsSL --retry 3 "$url/SHASUMS256.txt" | grep " $node.zip\$" | (cd "$work" && sha256sum -c -)
  unzip -q "$work/$node.zip" "$node/node.exe" "$node/LICENSE" -d "$work"
  export TARGET_NODE=$work/$node/node.exe
elif [[ ${TARGET_PLATFORM:-$(node -p process.platform)} == darwin && ${TARGET_CPU:-$(node -p process.arch)} != "$(node -p process.arch)" ]]; then
  # The Intel server ships the Intel build of the same Node.
  node=node-$(node -p process.version)-darwin-$TARGET_CPU
  url=https://nodejs.org/dist/$(node -p process.version)
  curl -fsSL --retry 3 -o "$work/$node.tar.gz" "$url/$node.tar.gz"
  curl -fsSL --retry 3 "$url/SHASUMS256.txt" | grep " $node.tar.gz\$" | (cd "$work" && shasum -a 256 -c -)
  tar -xzf "$work/$node.tar.gz" -C "$work" "$node/bin/node" "$node/LICENSE"
  export TARGET_NODE=$work/$node/bin/node
fi
vp install --frozen-lockfile --filter t3... --filter @t3tools/monorepo --filter @t3tools/scripts...
(cd apps/server && vp pack)
cp "$root/scripts/stage.mjs" scripts/stage.mjs
mkdir ../runtime
node scripts/stage.mjs ../runtime prepare
(cd ../runtime && vp install --prod --no-frozen-lockfile)
node scripts/stage.mjs ../runtime finish
node "$root/scripts/compress-office.mjs" ../runtime/apps/server/dist
cd ..
if [[ ${TARGET_PLATFORM:-$(node -p process.platform)} == linux ]]; then
  # The official Linux binary includes debug symbols. Keep the dynamic exports for addons.
  strip --strip-unneeded runtime/node
fi
if [[ -L "$root/server" || ( -e "$root/server" && ! -f "$root/server/.bundled" ) ]]; then
  echo "Move the existing server directory first." >&2
  exit 1
fi
touch runtime/.bundled
rm -rf "$root/server"
mv runtime "$root/server"
