# Build the named commands, or all of them, into target/out/<name>
build target *names:
  #!/usr/bin/env bash
  set -euo pipefail
  cargo build --release --target "{{target}}" {{ if names == "" { "--workspace" } else { "--package " + replace(names, " ", " --package ") } }}
  for dir in {{ if names == "" { "cmd/*/" } else { prepend("cmd/", replace(names, "-", "_")) } }}; do
    "{{just_executable()}}" --justfile "$dir/justfile" build "{{target}}"
  done

# Show which commands, or only the named ones, changed since their GitHub release, and their next version
update-check *names:
  #!/usr/bin/env bash
  set -euo pipefail
  # The -latest tags move, so a local copy would make later fetches fail
  git fetch --quiet --no-tags origin 'refs/tags/*:refs/tags/*' '^refs/tags/*-latest'
  released="$(mktemp -d)"
  trap 'rm -rf "$released"' EXIT
  dependencies() { sed 's/ (\*)$//' | grep -vE '[/\\](cmd|platform)[/\\][a-z0-9_]+\)' | sort -u; }
  tree_args=(--edges normal,build --target all --prefix none --format '{p} {f}')
  for dir in {{ if names == "" { "cmd/*/" } else { prepend("cmd/", replace(names, "-", "_")) } }}; do
    tree="$(cargo tree --quiet --manifest-path "$dir/Cargo.toml" "${tree_args[@]}")"
    read -r name declared _ <<< "$tree"
    tag="$(git for-each-ref --count=1 --sort=-version:refname --format='%(refname)' "refs/tags/$name-v*")"
    latest="${tag#"refs/tags/$name-"}"

    if ! [[ "$declared" =~ ^v([0-9]+)\.([0-9]+)\.([0-9]+)-local$ ]]; then
      echo "error: $name: version ${declared#v} must be x.y.z-local" >&2
      exit 1
    fi
    major="${BASH_REMATCH[1]}" minor="${BASH_REMATCH[2]}" patch="${BASH_REMATCH[3]}"
    if ! [[ "${latest:-v0.0.0}" =~ ^v([0-9]+)\.([0-9]+)\.([0-9]+)$ ]]; then
      echo "error: $name: can't work out the version after $latest" >&2
      exit 1
    fi
    next=("${BASH_REMATCH[1]}" "${BASH_REMATCH[2]}" "$((BASH_REMATCH[3] + 1))")
    # The declared version is the lowest one to release
    if (( major > next[0] || (major == next[0] && (minor > next[1] || (minor == next[1] && patch > next[2]))) )); then
      next=("$major" "$minor" "$patch")
    fi
    # .github/workflows/release.yaml parses the "release <name> v<version>" lines
    release="release $name v${next[0]}.${next[1]}.${next[2]}"

    if [ -z "$tag" ]; then
      echo "$release (first release)"
      continue
    fi

    sources="$(sed -nE 's#.*[/\\]((cmd|platform)[/\\][a-z0-9_]+)\).*#\1#p' <<< "$tree" | tr '\\' / | sort -u)"
    changed="$(git diff --name-only "$tag" -- $sources ':(exclude)*.md')"

    mkdir "$released/$name"
    git archive "$tag" | tar -xf - -C "$released/$name"
    released_tree="$(cargo tree --quiet --locked --manifest-path "$released/$name/Cargo.toml" --package "$name" "${tree_args[@]}")"
    updated="$(diff <(dependencies <<< "$released_tree") <(dependencies <<< "$tree") | sed -n 's/^</-/p; s/^>/+/p' || true)"
    changed="$changed${changed:+${updated:+$'\n'}}$updated"

    if [ -n "$changed" ]; then
      echo "$release (changed since $latest)"
      sed 's/^/  /' <<< "$changed"
    elif ! git diff --quiet "$tag" -- Cargo.toml rust-toolchain cmd/common.just; then
      echo "unchanged $name $latest (but shared build files changed)"
    else
      echo "unchanged $name $latest"
    fi
  done

# Write the versions of release tags (<name>-v<version>) into the commands' Cargo.toml, for a release build
set-versions *tags:
  #!/usr/bin/env bash
  set -euo pipefail
  for tag in {{tags}}; do
    name="${tag%-v*}" version="${tag##*-v}"
    manifest="cmd/${name//-/_}/Cargo.toml"
    sed "s/^version = \"[^\"]*-local\"/version = \"$version\"/" "$manifest" > "$manifest.new"
    mv "$manifest.new" "$manifest"
    grep -qF "version = \"$version\"" "$manifest"
  done
