#!/usr/bin/env bash
# Every deploy path and install command pins the release the tree records: the
# newest release record (docs/Capabilities.md's first `## [vN.N.N]`, with a
# CHANGELOG section of its own) while its tag does not exist yet, or else the
# highest `## [N.N.N]` CHANGELOG version whose `vN.N.N` tag exists, whatever
# the section order. The record commit moves every pin before its tag exists
# (scripts/release-record.sh), so the tagged commit already pins its own
# release and no PR follows the release. Nothing below hashes a release
# artifact: docker/Dockerfile.quickstart checks its tarball against the
# SHA256SUMS the release publishes. Needs the tags (actions/checkout with
# fetch-depth: 0).
#
# Pins checked, each against that version:
#   helm/maidan/values-prod.yaml          image.tag
#   helm/maidan-stack/values-prod.yaml    maidan.image.tag and postgresql.image.tag
#   docker/Dockerfile.quickstart          ARG MAIDAN_VERSION
#   compose.quickstart.yaml               the MAIDAN_VERSION default
#   k8s/overlays/prod/kustomization.yaml  newTag of maidan-server and maidan-postgres
#   listings/registry/server.json         its version and its package's image
#   listings/toolhive/server.json,
#   listings/docker/server.yaml           the image they name
#   docs/Quickstart.md, docs/Production.md every ghcr.io/david-engelmann/maidan-{server,
#                                         cli,postgres}:vN.N.N and MAIDAN_TAG=vN.N.N
#   docs/Pi.md                            its image pins, MAIDAN_TAG=vN.N.N and the
#                                         release link the native install downloads
#   plugins/maidan/.claude-plugin/plugin.json,
#   .cursor-plugin/plugin.json, plugin.json,
#   gemini-extension.json                 their version, the release without its v
set -euo pipefail
cd "$(dirname "$0")/.."

die() {
  echo "deploy pins: $*" >&2
  exit 1
}

# Higher semver, compared numerically so section order cannot pick an older tag.
version_gt() {
  local IFS=.
  local -a a=($1) b=($2)
  local i
  for i in 0 1 2; do
    if (( 10#${a[i]:-0} > 10#${b[i]:-0} )); then
      return 0
    fi
    if (( 10#${a[i]:-0} < 10#${b[i]:-0} )); then
      return 1
    fi
  done
  return 1
}

# A release that was tagged but never published has no images to pin
# (v418.0.0's scan failed; v420.0.0's aarch64 build had no npm), so it is not
# a pin target. Each such release is one line here, with its reason.
unpublished=" $(grep -oE '^[0-9]+\.[0-9]+\.[0-9]+' scripts/unpublished-releases 2>/dev/null | tr '\n' ' ') "
best=""
while read -r version; do
  [[ "$unpublished" == *" ${version} "* ]] && continue
  if git rev-parse -q --verify "refs/tags/v${version}" >/dev/null; then
    if [[ -z "$best" ]] || version_gt "$version" "$best"; then
      best="$version"
    fi
  fi
done < <(grep -oE '^## \[[0-9]+\.[0-9]+\.[0-9]+\]' CHANGELOG.md | grep -oE '[0-9]+\.[0-9]+\.[0-9]+')
[[ -n "$best" ]] || die "no CHANGELOG section has its tag here (fetch the tags: fetch-depth: 0)"
expected="v${best}"
# The release record moves every pin to the release it records before that
# release is tagged, so the record commit passes CI and is promoted and tagged
# as it is: the Capabilities head, when it is newer than every tagged section,
# has no tag yet and has a CHANGELOG section of its own.
record="$(grep -m 1 -oE '^## \[v[0-9]+\.[0-9]+\.[0-9]+\]' docs/Capabilities.md | grep -oE '[0-9]+\.[0-9]+\.[0-9]+' || true)"
if [[ -n "$record" ]] && version_gt "$record" "$best" \
  && ! git rev-parse -q --verify "refs/tags/v${record}" >/dev/null \
  && grep -qE "^## \[${record//./\\.}\]" CHANGELOG.md; then
  expected="v${record}"
fi

failures=()
checked=()

# pin <file> <count> <ERE matching the pin, with vN.N.N in it>: the file has
# exactly <count> such pins (none moved out of the pattern's reach), each at
# the expected version. <count> 0 means "one or more".
pin() {
  local file="$1" count="$2" pattern="$3" found=0 line text version
  [[ -f "$file" ]] || die "$file is missing"
  while IFS=: read -r line text; do
    [[ -n "$line" ]] || continue
    found=$((found + 1))
    version="$(grep -oE 'v[0-9]+\.[0-9]+\.[0-9]+' <<<"$text" | head -n 1)"
    checked+=("${file}:${line}")
    [[ "$version" == "$expected" ]] ||
      failures+=("${file}:${line} pins ${version}: ${text}")
  done < <(grep -noE "$pattern" "$file" || true)
  if [[ "$count" -eq 0 ]]; then
    [[ "$found" -gt 0 ]] || die "$file: no pin matches ${pattern}; if it moved, update this script"
  else
    [[ "$found" -eq "$count" ]] || \
      die "$file: expected ${count} pin(s) matching ${pattern}, found ${found}; if one moved, update this script"
  fi
}

v='v[0-9]+\.[0-9]+\.[0-9]+'
image="ghcr\.io/david-engelmann/maidan-(server|cli|postgres):${v}"

pin helm/maidan/values-prod.yaml 1 "^  tag: ${v}$"
# maidan.image.tag (the server) and postgresql.image.tag (maidan-postgres).
pin helm/maidan-stack/values-prod.yaml 2 "^    tag: ${v}$"
pin docker/Dockerfile.quickstart 1 "^ARG MAIDAN_VERSION=${v}$"
pin compose.quickstart.yaml 1 "MAIDAN_VERSION: \\$\\{MAIDAN_VERSION:-${v}\\}"
pin k8s/overlays/prod/kustomization.yaml 2 "^    newTag: ${v}$"
pin docs/Quickstart.md 0 "${image}"
pin docs/Quickstart.md 1 "^MAIDAN_TAG=${v}$"
pin docs/Production.md 1 "^MAIDAN_TAG=${v}$"
# The catalog listings under listings/ name the published image too: the
# registry entry's package (one canonical reference), and the image in
# ToolHive and Docker.
pin listings/registry/server.json 1 "\"identifier\": \"${image}\""
pin listings/toolhive/server.json 0 "${image}"
pin listings/docker/server.yaml 0 "${image}"
# The registry entry's own version is the release without its v.
registry_version="$(grep -oE '^  "version": "[0-9]+\.[0-9]+\.[0-9]+"' listings/registry/server.json | grep -oE '[0-9]+\.[0-9]+\.[0-9]+' || true)"
[[ "v${registry_version}" == "$expected" ]] || \
  failures+=("listings/registry/server.json version is ${registry_version:-missing}, not ${expected#v}")
# The plugin manifests carry the release as their version, so a HOL checked
# release of a tag is the version the registry lists rather than a separate
# 0.1.0 it never matches.
for manifest in plugins/maidan/.claude-plugin/plugin.json .cursor-plugin/plugin.json plugin.json gemini-extension.json; do
  manifest_version="$(grep -oE '^  "version": "[0-9]+\.[0-9]+\.[0-9]+"' "$manifest" | grep -oE '[0-9]+\.[0-9]+\.[0-9]+' || true)"
  [[ "v${manifest_version}" == "$expected" ]] || \
    failures+=("${manifest} version is ${manifest_version:-missing}, not ${expected#v}")
done
pin docs/Pi.md 0 "${image}"
pin docs/Pi.md 1 "^MAIDAN_TAG=${v}$"
pin docs/Pi.md 1 "releases/tag/${v}"

if [[ "${#failures[@]}" -gt 0 ]]; then
  echo "deploy pins: the tree records ${expected}; every pin moves with its release record (scripts/release-record.sh):" >&2
  printf '  %s\n' "${failures[@]}" >&2
  exit 1
fi
echo "deploy pins: ${#checked[@]} pins at ${expected}: ${checked[*]}"
