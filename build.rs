fn main() {
    let config = slint_build::CompilerConfiguration::new()
        .with_style("fluent".into())
        .with_bundled_translations(po_files())
        .with_default_translation_context(slint_build::DefaultTranslationContext::None);
    slint_build::compile_with_config("ui/app.slint", config).expect("compilation de l'interface");
    exe_icon();
    tray_icon();
}

/// Icône près de l'horloge, dessinée ici une fois pour toutes : 32×32, RVBA non prémultiplié.
fn tray_icon() {
    const N: u32 = 32;
    let data = std::fs::read("ui/icons/app.svg").expect("icône SVG");
    let tree = resvg::usvg::Tree::from_data(&data, &resvg::usvg::Options::default()).expect("SVG lisible");
    let mut pixmap = resvg::tiny_skia::Pixmap::new(N, N).expect("image");
    let s = N as f32 / tree.size().width().max(tree.size().height());
    resvg::render(&tree, resvg::tiny_skia::Transform::from_scale(s, s), &mut pixmap.as_mut());
    let rgba: Vec<u8> = pixmap
        .pixels()
        .iter()
        .flat_map(|p| {
            let c = p.demultiply();
            [c.red(), c.green(), c.blue(), c.alpha()]
        })
        .collect();
    let out = std::path::PathBuf::from(std::env::var("OUT_DIR").unwrap()).join("tray.rgba");
    std::fs::write(out, rgba).expect("écriture de l'icône");
}

/// Icône de l'exécutable (Explorateur, épinglage, démarrage) : ui/icons/app.svg dessinée
/// en plusieurs tailles, rangées dans un .ico (images PNG) puis dans les ressources.
fn exe_icon() {
    const SVG: &str = "ui/icons/app.svg";
    println!("cargo:rerun-if-changed={SVG}");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let data = std::fs::read(SVG).expect("icône SVG");
    let tree = resvg::usvg::Tree::from_data(&data, &resvg::usvg::Options::default()).expect("SVG lisible");
    let sizes = [16u32, 20, 24, 32, 40, 48, 64, 256];
    let pngs: Vec<Vec<u8>> = sizes
        .iter()
        .map(|&n| {
            let mut pixmap = resvg::tiny_skia::Pixmap::new(n, n).expect("image");
            let s = n as f32 / tree.size().width().max(tree.size().height());
            resvg::render(&tree, resvg::tiny_skia::Transform::from_scale(s, s), &mut pixmap.as_mut());
            pixmap.encode_png().expect("PNG")
        })
        .collect();

    let mut ico = Vec::new();
    ico.extend_from_slice(&[0, 0, 1, 0]);
    ico.extend_from_slice(&(sizes.len() as u16).to_le_bytes());
    let mut offset = 6 + 16 * sizes.len() as u32;
    for (n, png) in sizes.iter().zip(&pngs) {
        let b = if *n >= 256 { 0 } else { *n as u8 };
        ico.extend_from_slice(&[b, b, 0, 0]);
        ico.extend_from_slice(&1u16.to_le_bytes());
        ico.extend_from_slice(&32u16.to_le_bytes());
        ico.extend_from_slice(&(png.len() as u32).to_le_bytes());
        ico.extend_from_slice(&offset.to_le_bytes());
        offset += png.len() as u32;
    }
    for png in &pngs {
        ico.extend_from_slice(png);
    }
    let out = std::path::PathBuf::from(std::env::var("OUT_DIR").unwrap()).join("rcstalk.ico");
    std::fs::write(&out, ico).expect("écriture du .ico");

    // (winresource n'est là que pour une compilation sous Windows, voir Cargo.toml.)
    #[cfg(windows)]
    {
        let mut res = winresource::WindowsResource::new();
        res.set_icon(out.to_str().unwrap());
        res.set("ProductName", "RCSTalk");
        res.set("FileDescription", "RCSTalk");
        if let Err(e) = res.compile() {
            println!("cargo:warning=icône de l'exécutable non ajoutée : {e}");
        }
    }
}

/// Fichiers .po de l'interface (fr, es), produits à partir de i18n/textes.json, seule
/// source des traductions (les textes Rust la lisent aussi, voir src/i18n.rs).
fn po_files() -> std::path::PathBuf {
    const SRC: &str = "i18n/textes.json";
    println!("cargo:rerun-if-changed={SRC}");
    let table: Vec<std::collections::HashMap<String, String>> =
        serde_json::from_str(&std::fs::read_to_string(SRC).expect("textes.json")).expect("textes.json lisible");
    // Textes Rust : table triée, lue telle quelle par src/i18n.rs (rien à préparer au lancement).
    let mut rows: std::collections::BTreeMap<&str, [&str; 2]> = Default::default();
    for e in &table {
        if let (Some(en), Some(fr), Some(es)) = (e.get("en"), e.get("fr"), e.get("es")) {
            rows.insert(en, [fr, es]);
        }
    }
    let rows: Vec<_> = rows.into_iter().collect();
    std::fs::write(
        std::path::PathBuf::from(std::env::var("OUT_DIR").unwrap()).join("i18n.in"),
        format!("&{rows:?}"),
    )
    .expect("écriture des textes");
    let q = |s: &str| format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""));
    let root = std::path::PathBuf::from(std::env::var("OUT_DIR").unwrap()).join("i18n");
    for lang in ["fr", "es"] {
        let dir = root.join(lang).join("LC_MESSAGES");
        std::fs::create_dir_all(&dir).expect("dossier i18n");
        let mut po = format!(
            "msgid \"\"\nmsgstr \"\"\n\"Content-Type: text/plain; charset=UTF-8\\n\"\n\"Language: {lang}\\n\"\n\n"
        );
        for e in &table {
            if let (Some(en), Some(tr)) = (e.get("en"), e.get(lang)) {
                po.push_str(&format!("msgid {}\nmsgstr {}\n\n", q(en), q(tr)));
            }
        }
        std::fs::write(dir.join("rcstalk.po"), po).expect("écriture .po");
    }
    root
}
