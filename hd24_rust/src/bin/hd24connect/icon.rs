use fltk::image::IcoImage;
use fltk::prelude::*;
use fltk::window::Window;

pub const ICON_ICO: &[u8] = include_bytes!("../../../assets/hd24connect.ico");

pub fn apply(window: &mut Window) {
    let Ok(icon) = IcoImage::from_data(ICON_ICO) else {
        return;
    };
    window.set_icon(Some(icon));
}
