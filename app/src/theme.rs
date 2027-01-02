//! The kit's theme (palette, radii, fonts) and Loupe's own sizes. Ask for a new token in the kit instead of hard-coding
//! a color in a view. Syntax colors come from the selected code theme (loupe_code's theme list), not from here.
use gpui_kit::{Pixels, px};

pub use gpui_ui::theme::*;

pub const FILE_ROW: f32 = 26.;              // file and folder rows
pub const STRIP_HEIGHT: Pixels = px(44.);   // title bar, banners
pub const HEADER_HEIGHT: Pixels = px(42.);  // a file's header
