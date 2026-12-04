//! Pixel checks for n9-comp headless screenshots.
//!
//! `n9-shotcheck <png> <expect-name>` where expect-name is `layers` or `callui`.

use image::ImageReader;
use std::env;
use std::process::ExitCode;

const EXPECT_W: u32 = 1080;
const EXPECT_H: u32 = 2340;
const SIZE_SLOP: i64 = 2;
const CHANNEL_TOL: u8 = 8;

struct Sample {
    x: u32,
    y: u32,
    rgb: [u8; 3],
    note: &'static str,
}

const LAYERS: [Sample; 4] = [
    Sample { x: 540, y: 20, rgb: [0x1b, 0x1b, 0x1f], note: "status bar" },
    Sample { x: 540, y: 400, rgb: [0xa8, 0xc7, 0xfa], note: "app" },
    Sample { x: 540, y: 2300, rgb: [0x2b, 0x2d, 0x31], note: "gesture bar" },
    Sample { x: 20, y: 400, rgb: [0xa8, 0xc7, 0xfa], note: "full width app" },
];

const CALLUI: [Sample; 3] = [
    Sample { x: 540, y: 1200, rgb: [0xff, 0xb4, 0xab], note: "callui center" },
    Sample { x: 20, y: 20, rgb: [0x1a, 0x23, 0x7e], note: "lock corner" },
    Sample { x: 1060, y: 20, rgb: [0x1a, 0x23, 0x7e], note: "lock corner" },
];

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.iter().any(|arg| arg == "-h" || arg == "--help") {
        usage();
        return ExitCode::SUCCESS;
    }
    if args.len() != 2 {
        usage();
        return ExitCode::from(2);
    }
    let png = &args[0];
    let expect = &args[1];

    let samples: &[Sample] = match expect.as_str() {
        "layers" => &LAYERS,
        "callui" => &CALLUI,
        _ => {
            eprintln!("FAIL: unknown expect-name `{expect}` (expected layers or callui)");
            return ExitCode::from(2);
        }
    };

    let rgb = match ImageReader::open(png).map_err(|err| err.to_string()).and_then(|reader| {
        reader.decode().map_err(|err| err.to_string())
    }) {
        Ok(image) => image.into_rgb8(),
        Err(err) => {
            eprintln!("FAIL {expect}: cannot read {png}: {err}");
            return ExitCode::from(1);
        }
    };

    let (width, height) = rgb.dimensions();
    let mut failed = false;
    if (i64::from(width) - i64::from(EXPECT_W)).abs() > SIZE_SLOP
        || (i64::from(height) - i64::from(EXPECT_H)).abs() > SIZE_SLOP
    {
        eprintln!(
            "FAIL {expect}: size {width}x{height} expected {EXPECT_W}x{EXPECT_H} (±{SIZE_SLOP})"
        );
        failed = true;
    }

    for sample in samples {
        if sample.x >= width || sample.y >= height {
            eprintln!(
                "FAIL {expect} ({},{}): out of bounds for {width}x{height} ({})",
                sample.x, sample.y, sample.note
            );
            failed = true;
            continue;
        }
        let pixel = rgb.get_pixel(sample.x, sample.y).0;
        if pixel[0].abs_diff(sample.rgb[0]) > CHANNEL_TOL
            || pixel[1].abs_diff(sample.rgb[1]) > CHANNEL_TOL
            || pixel[2].abs_diff(sample.rgb[2]) > CHANNEL_TOL
        {
            eprintln!(
                "FAIL {expect} ({},{}): got rgb({},{},{}) expected rgb({},{},{}) ({})",
                sample.x,
                sample.y,
                pixel[0],
                pixel[1],
                pixel[2],
                sample.rgb[0],
                sample.rgb[1],
                sample.rgb[2],
                sample.note
            );
            failed = true;
        }
    }

    if failed {
        ExitCode::from(1)
    } else {
        println!("OK");
        ExitCode::SUCCESS
    }
}

fn usage() {
    eprintln!("usage: n9-shotcheck <png> <layers|callui>");
}
