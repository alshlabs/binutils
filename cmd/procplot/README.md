# procplot

Runs a command and records its CPU, memory and disk usage over time in `procplot.csv`, or the file given with `--report`. An existing report is only replaced with `--override-report`. See `procplot exec --help` for the interval, units and columns.

```bash
procplot exec --report build.csv -- cargo build
```
