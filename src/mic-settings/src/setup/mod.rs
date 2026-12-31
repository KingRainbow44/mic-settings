#[cfg(windows)]
pub mod elevated;
#[cfg(windows)]
mod ending;
pub mod install;
#[cfg(all(test, windows))]
mod machine_tests;
pub mod repair;
pub mod uninstall;
pub mod verdict;
