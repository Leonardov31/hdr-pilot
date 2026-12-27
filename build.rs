#[path = "src/icon.rs"]
mod icon;

fn main() {
    println!("cargo:rerun-if-changed=src/icon.rs");
    let out = std::path::PathBuf::from(std::env::var("OUT_DIR").expect("OUT_DIR"));
    let file = out.join("icon.ico");
    // As notificações só aceitam PNG.
    let png = std::fs::File::create(out.join("icon.png")).expect("criar o PNG");
    let mut encoder = png::Encoder::new(png, 64, 64);
    encoder.set_color(png::ColorType::Rgba);
    encoder.write_header().and_then(|mut w| w.write_image_data(&icon::rgba(64))).expect("gravar o PNG");
    std::fs::write(&file, icon::ico()).expect("gravar o ícone");
    winresource::WindowsResource::new()
        .set_icon(file.to_str().expect("caminho UTF-8"))
        // É o nome que aparece no Gerenciador de Tarefas.
        .set("FileDescription", "HDR Pilot")
        .set("ProductName", "HDR Pilot")
        .compile()
        .expect("incluir o ícone no executável");
}
