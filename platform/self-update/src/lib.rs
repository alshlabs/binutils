mod self_update;
mod upgrade;

pub use self::self_update::SelfUpdateCommand;
pub use self::self_update::main;
pub use self::upgrade::UpgradeOptions;
pub use self::upgrade::check_for_update;
