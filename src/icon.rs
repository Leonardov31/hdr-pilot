//! Sol sobre um fundo arredondado, desenhado em código. Também é usado pelo `build.rs`.

/// Pixels RGBA, com as bordas suavizadas.
pub fn rgba(size: u32) -> Vec<u8> {
    const SAMPLES: u32 = 4;
    let mut out = Vec::with_capacity((size * size * 4) as usize);
    let scale = 32.0 / (size * SAMPLES) as f32;
    for y in 0..size {
        for x in 0..size {
            let (mut sum, mut hits) = ([0u32; 3], 0u32);
            for i in 0..SAMPLES * SAMPLES {
                let px = ((x * SAMPLES + i % SAMPLES) as f32 + 0.5) * scale - 16.0;
                let py = ((y * SAMPLES + i / SAMPLES) as f32 + 0.5) * scale - 16.0;
                if let Some(color) = sample(px, py) {
                    hits += 1;
                    (0..3).for_each(|c| sum[c] += color[c]);
                }
            }
            let average = |c: usize| sum[c].checked_div(hits).unwrap_or(0) as u8;
            out.extend([average(0), average(1), average(2), (hits * 255 / (SAMPLES * SAMPLES)) as u8]);
        }
    }
    out
}

/// Cor em um ponto do desenho de 32x32 com origem no centro.
fn sample(x: f32, y: f32) -> Option<[u32; 3]> {
    let r = x.hypot(y);
    let ray = (y.atan2(x) * 8.0).cos() > 0.35 && (8.8..12.4).contains(&r);
    let corner = (x.abs() - 9.0).max(0.0).hypot((y.abs() - 9.0).max(0.0));
    if r < 6.6 || ray {
        Some([255, 200, 60])
    } else if corner < 7.0 {
        Some([32, 34, 48])
    } else {
        None
    }
}

/// Arquivo .ico com os tamanhos que o Windows usa.
#[allow(dead_code)] // só o build.rs usa
pub fn ico() -> Vec<u8> {
    const SIZES: [u32; 8] = [16, 20, 24, 32, 40, 48, 64, 128];
    let mut out = vec![0, 0, 1, 0, SIZES.len() as u8, 0];
    let mut images = Vec::new();
    for size in SIZES {
        let mut image = Vec::new();
        // BITMAPINFOHEADER; a altura conta também a máscara.
        for v in [40, size, size * 2, 1 | 32 << 16, 0, 0, 0, 0, 0, 0] {
            image.extend(v.to_le_bytes());
        }
        for row in rgba(size).chunks((size * 4) as usize).rev() {
            row.chunks(4).for_each(|p| image.extend([p[2], p[1], p[0], p[3]]));
        }
        // Máscara vazia: a transparência vem do canal alfa.
        image.resize(image.len() + (size.div_ceil(32) * 4 * size) as usize, 0);
        out.extend([size as u8, size as u8, 0, 0, 1, 0, 32, 0]);
        out.extend((image.len() as u32).to_le_bytes());
        out.extend(((6 + 16 * SIZES.len() + images.len()) as u32).to_le_bytes());
        images.extend(image);
    }
    out.extend(images);
    out
}
