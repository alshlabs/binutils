#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, clap::ValueEnum)]
pub enum Channel {
  #[default]
  Stable,
  Beta,
  Dev,
  Canary,
}

impl Channel {
  pub fn name(self) -> &'static str {
    match self {
      Self::Stable => "stable",
      Self::Beta => "beta",
      Self::Dev => "dev",
      Self::Canary => "canary",
    }
  }
}
