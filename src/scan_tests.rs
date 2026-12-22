//! Scanner streaks over print, made up here.
use crate::cleanup;
use image::{imageops, Rgb, RgbImage};

fn stripe_x(x: u32, y: u32, h: u32, kind: usize) -> Option<(u32, u32)> {
    match kind {
        0 => Some((x, 126)),
        1 => Some((x + 12 * y / h, 170)),
        2 if y % 85 < 46 => Some((x, 165)),
        3 => Some((x, 235)),
        _ => None,
    }
}

fn damage(img: &mut RgbImage, x: u32, kind: usize) {
    for y in 0..img.height() {
        let Some((col, level)) = stripe_x(x, y, img.height(), kind) else { continue };
        for k in col..col + 2 {
            let px = img.get_pixel_mut(k, y);
            for c in &mut px.0 {
                *c = ((*c as u32 * level + 127) / 255) as u8;
            }
        }
    }
}

#[test]
fn repairs_translucent_tracks_but_preserves_crossings() {
    let mut img = RgbImage::from_pixel(600, 930, Rgb([255; 3]));
    for y in 440..452 {
        for x in 20..540 {
            img.put_pixel(x, y, Rgb([81, 64, 160]));
        }
    }
    let mut damaged = img.clone();
    for i in 0..4 {
        damage(&mut damaged, 80 + i as u32 * 122, i);
    }
    for (mut pic, direction) in [(damaged.clone(), "vertical"), (imageops::rotate90(&damaged), "horizontal")] {
        assert_eq!(cleanup::repair_scan_lines(&mut pic, direction, 50), 4);
        let fixed = if direction == "vertical" { pic } else { imageops::rotate270(&pic) };
        for y in [35, 445, 695] {
            for x in 30..525 {
                let got = fixed.get_pixel(x, y);
                let reference = img.get_pixel(x, y);
                assert!((0..3).all(|c| got[c].abs_diff(reference[c]) <= 2), "{x},{y}: {got:?}");
            }
        }
    }
}

#[test]
fn printed_grid_is_unchanged() {
    let grid = RgbImage::from_fn(540, 730, |x, y| {
        if (35..506).contains(&x) && (30..700).contains(&y) && (x % 35 == 0 || y % 41 == 0) {
            Rgb([155; 3])
        } else {
            Rgb([255; 3])
        }
    });
    let mut fixed = grid.clone();
    assert_eq!(cleanup::repair_scan_lines(&mut fixed, "both", 50), 0);
    assert_eq!(fixed, grid);
}
