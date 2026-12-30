use std::time::Duration;

use clap::ValueEnum;

#[derive(Default, Debug, Clone, ValueEnum)]
pub enum MemoryUnits {
  #[default]
  Mb,
  Kb,
  B,
}

impl MemoryUnits {
  pub fn get_unit(&self) -> String {
    match self {
      MemoryUnits::Mb => "mb".to_string(),
      MemoryUnits::Kb => "kb".to_string(),
      MemoryUnits::B => "b".to_string(),
    }
  }
}

#[derive(Default, Debug, Clone, ValueEnum)]
pub enum TimeUnits {
  S,
  #[default]
  Ms,
}

impl TimeUnits {
  pub fn to_f64(
    &self,
    t: Duration,
  ) -> f64 {
    #[allow(clippy::cast_precision_loss)]
    match self {
      TimeUnits::S => t.as_secs_f64(),
      TimeUnits::Ms => t.as_millis() as f64,
    }
  }

  pub fn get_unit(&self) -> String {
    match self {
      TimeUnits::S => "s".to_string(),
      TimeUnits::Ms => "ms".to_string(),
    }
  }
}
