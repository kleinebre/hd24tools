#![allow(dead_code)]
#![allow(non_camel_case_types)]
#![allow(non_snake_case)]
#![allow(unused_imports)]
#![allow(unused_mut)]
#![allow(unused_variables)]
#![allow(clippy::missing_transmute_annotations)]
#![allow(clippy::needless_update)]

use fltk::valuator::ScrollbarType as RollerType;

include!(concat!(env!("OUT_DIR"), "/dialog_fromto.rs"));
include!(concat!(env!("OUT_DIR"), "/dialog_newsong.rs"));
include!(concat!(env!("OUT_DIR"), "/dialog_options.rs"));
include!(concat!(env!("OUT_DIR"), "/dialog_setlocate.rs"));
include!(concat!(env!("OUT_DIR"), "/dialog_trackslip.rs"));
include!(concat!(env!("OUT_DIR"), "/ui_hd24connect.rs"));
include!(concat!(env!("OUT_DIR"), "/ui_mixer.rs"));
include!(concat!(env!("OUT_DIR"), "/ui_recorder.rs"));
