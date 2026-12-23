//! Compatibility shim after removing OpenCode's free-model picker.

use opencode_ui::palette::Pal;
use rune::{Cx, El, KeyEvent, Tx};

use crate::ConnectHost;

pub fn open(_: &mut dyn ConnectHost, _: &mut Tx) {}

pub fn preview(_: &mut dyn ConnectHost) {}

pub fn close(_: &mut dyn ConnectHost, _: &mut Tx) {}

pub fn key(_: &dyn ConnectHost, _: &KeyEvent, _: &mut Tx) -> bool {
    false
}

pub fn layer<H: ConnectHost + 'static>(_: &H, _: &Pal, _: &Cx<H>) -> Vec<El> {
    Vec::new()
}

pub fn dialog<H: ConnectHost + 'static>(_: &H, _: &Pal, _: [f32; 2]) -> Vec<El> {
    Vec::new()
}
