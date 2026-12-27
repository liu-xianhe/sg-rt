#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    sg_rt::ui::run();
}
