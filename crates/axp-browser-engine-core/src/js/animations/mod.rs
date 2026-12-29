//! Web Animations: `Element.animate()`, `Animation`, `KeyframeEffect`, `getAnimations()`, and the
//! events of CSS transitions and animations.

mod animation;
mod clock;
mod effect;
mod events;
mod frame;
mod install;
mod keyframes;
mod list;
mod registry;
#[cfg(test)]
mod tests;
mod timing;

pub(crate) use frame::run_animation_steps;
pub(crate) use install::install_animation_interfaces;
pub(crate) use list::{document_get_animations, element_animate, element_get_animations};
