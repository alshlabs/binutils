# Copy the compiled binary into target/out/<name>
build target:
  #!/usr/bin/env bash
  set -euo pipefail
  out="../../target/out/{{bin}}"
  rm -rf "$out"
  mkdir -p "$out"
  cp "../../target/{{target}}/release/{{bin}}{{ if target =~ 'windows' { ".exe" } else { "" } }}" "$out/"

# Show whether this command changed since its GitHub release
update-check:
  @"{{just_executable()}}" --justfile ../../justfile update-check "{{bin}}"
