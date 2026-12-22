//! craftlink: send clips from FilmCraft to EffectCraft and bring the render back, driving both
//! apps through their control channel (`--control <port>`).

pub mod auth;
pub mod control;
pub mod discover;
pub mod effectcraft;
pub mod filmcraft;
pub mod links;
pub mod push;
pub mod time;
