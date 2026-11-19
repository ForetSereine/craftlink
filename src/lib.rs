//! craftlink: send clips from FilmCraft to EffectCraft and bring the render back, driving both
//! apps through their control channel (`--control <port>`).

pub mod control;
pub mod effectcraft;
pub mod filmcraft;
pub mod links;
pub mod push;
pub mod time;
