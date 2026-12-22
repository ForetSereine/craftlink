//! craftlink: send clips from FilmCraft to EffectCraft and bring the render back, driving both
//! apps through their control channel (`--control <port>`). Also links DaVinci Resolve, free edition
//! included, to EffectCraft ([`resolve`]) and FilmCraft ([`timeline_push`]), and serves it to MCP clients ([`mcp`]).

pub mod auth;
pub mod control;
pub mod discover;
pub mod effectcraft;
pub mod filmcraft;
pub mod links;
pub mod mcp;
pub mod push;
pub mod resolve;
pub mod resolve_push;
pub mod time;
pub mod timeline_push;
