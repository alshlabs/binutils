# Build the named commands, or all of them, into target/out/<name>
build target *names:
  #!/usr/bin/env bash
  set -euo pipefail
  cargo build --release --target "{{target}}" {{ if names == "" { "--workspace" } else { "--package " + replace(names, " ", " --package ") } }}
  for dir in {{ if names == "" { "cmd/*/" } else { prepend("cmd/", replace(names, "-", "_")) } }}; do
    "{{just_executable()}}" --justfile "$dir/justfile" build "{{target}}"
  done

# Show which commands, or only the named ones, changed since their GitHub release
update-check *names:
  #!/usr/bin/env bash
  set -euo pipefail
  # The -latest tags move, so a local copy would make later fetches fail
  git fetch --quiet --no-tags origin 'refs/tags/*:refs/tags/*' '^refs/tags/*-latest'
  for dir in {{ if names == "" { "cmd/*/" } else { prepend("cmd/", replace(names, "-", "_")) } }}; do
    tree="$(cargo tree --quiet --manifest-path "$dir/Cargo.toml" --edges normal,build --target all --prefix none)"
    read -r name version _ <<< "$tree"
    tag="refs/tags/$name-$version"
    if ! git rev-parse --quiet --verify "$tag" >/dev/null; then
      echo "$name: $version is not released yet, the next push to main releases it"
      continue
    fi
    sources="$(sed -nE 's#.*[/\\]((cmd|platform)[/\\][a-z0-9_]+)\).*#\1#p' <<< "$tree" | tr '\\' / | sort -u)"
    changed="$(git diff --name-only "$tag" -- $sources ':(exclude)*.md')"
    if [ -n "$changed" ]; then
      echo "$name: changed since $version, bump its version to release this:"
      sed 's/^/  /' <<< "$changed"
    elif ! git diff --quiet "$tag" -- Cargo.toml Cargo.lock rust-toolchain cmd/common.just; then
      echo "$name: unchanged since $version, but shared build files changed"
    else
      echo "$name: unchanged since $version"
    fi
  done
