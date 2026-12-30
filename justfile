# Build the named commands, or all of them, into target/out/<name>
build target *names:
  #!/usr/bin/env bash
  set -euo pipefail
  cargo build --release --target "{{target}}" {{ if names == "" { "--workspace" } else { "--package " + replace(names, " ", " --package ") } }}
  for dir in {{ if names == "" { "cmd/*/" } else { prepend("cmd/", replace(names, "-", "_")) } }}; do
    "{{just_executable()}}" --justfile "$dir/justfile" build "{{target}}"
  done
