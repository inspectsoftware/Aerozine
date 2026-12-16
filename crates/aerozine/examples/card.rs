use std::path::PathBuf;

use aerozine::Brand;
use aerozine::brand::{Layer, Pt, Shape};

const ROALT_MARK: &[Layer] = &[
    Layer { shapes: &[Shape::Rect { x: 1.0, y: 1.0, w: 9.0, h: 9.0, r: 1.6 }], color: 0xf5f5f5, turn: None },
    Layer {
        shapes: &[Shape::Rect { x: 7.5, y: 7.5, w: 8.0, h: 8.0, r: 1.6 }, Shape::Rect { x: 10.3, y: 10.3, w: 2.4, h: 2.4, r: 0.5 }],
        color: 0x949494,
        turn: Some((15.0, Pt(11.5, 11.5))),
    },
];

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let brand = if args.iter().any(|a| a == "--as-roalt") {
        Brand { name: "RoALT".into(), view: 18.0, mark: ROALT_MARK, open: Some(std::sync::Arc::new(|| println!("open RoALT"))) }
    } else {
        Brand { open: Some(std::sync::Arc::new(|| println!("open Aerozine"))), ..Brand::aerozine() }
    };
    let data_dir = std::env::var_os("LOCALAPPDATA").map_or_else(std::env::temp_dir, PathBuf::from).join("Aerozine");
    #[cfg(windows)]
    match aerozine::card::demo::run(&args, &data_dir, &brand) {
        Some(code) => std::process::exit(code),
        None => eprintln!("usage: card demo <place id> [--state light|rtl|error|motion|still]… | card shot <place id> [out dir] [--as-roalt]"),
    }
    #[cfg(not(windows))]
    eprintln!("the launch card is Windows-only ({} for {})", brand.name, data_dir.display());
}
