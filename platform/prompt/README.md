# platform-prompt

Asks the user a yes/no question on the terminal.

## API

- `confirm(question)`: prints `<question> [y/N]` and reads a line from stdin. Only `y` or `Y` returns `true`.

## Example

```rust
if platform_prompt::confirm("Delete 3 files?")? {
  println!("Deleting");
}
```
