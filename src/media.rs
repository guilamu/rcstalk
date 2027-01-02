//! Pièces jointes : vignettes des images, noms de fichiers sûrs, types MIME, presse-papiers,
//! et texte des bulles avec liens cliquables.

use std::path::{Path, PathBuf};

use slint::{Rgba8Pixel, SharedPixelBuffer};

/// Taille d'affichage maximale, en points.
pub const SHOW_MAX_W: f32 = 240.0;
pub const SHOW_MAX_H: f32 = 320.0;
/// Limite d'un fichier envoyé (le téléphone refuse au-delà, MMS compris il réduit les images).
pub const SEND_MAX_BYTES: u64 = 100 << 20;

/// Nom donné à une image collée.
pub const PASTED_NAME: &str = "image.png";

/// Vignette prête à afficher : pixels, et taille d'affichage en points.
pub struct Thumbnail {
    pub pixels: SharedPixelBuffer<Rgba8Pixel>,
    pub width: f32,
    pub height: f32,
}

/// Décode une image reçue, à l'endroit.
fn decode(bytes: &[u8]) -> Option<image::DynamicImage> {
    use image::ImageDecoder;
    // Une image piégée peut annoncer 100 000 × 100 000 pixels pour quelques Ko : refusée
    // avant d'allouer. Les photos de téléphone (jusqu'à 200 Mpx) restent en dessous.
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(16_384);
    limits.max_image_height = Some(16_384);
    limits.max_alloc = Some(512 << 20);
    let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes)).with_guessed_format().ok()?;
    reader.limits(limits);
    let mut decoder = reader.into_decoder().ok()?;
    // Photo prise en portrait : le téléphone la range couchée avec une étiquette EXIF.
    let orientation = decoder.orientation().ok();
    let mut img = image::DynamicImage::from_decoder(decoder).ok()?;
    if let Some(o) = orientation {
        img.apply_orientation(o);
    }
    Some(img)
}

/// Décode une image et la réduit exactement à sa taille d'affichage × `scale` (facteur
/// d'échelle de l'écran) : le rendu logiciel de Slint n'a plus à la redimensionner (il le
/// fait sans lissage). Appelé hors du fil de l'interface.
pub fn thumbnail(bytes: &[u8], scale: f32) -> Option<Thumbnail> {
    let img = decode(bytes)?;
    let (w, h) = display_size(img.width() as f32, img.height() as f32);
    let (pw, ph) = pixels(w, h, scale);
    let img = if (pw, ph) == (img.width(), img.height()) {
        img
    } else {
        img.resize_exact(pw, ph, image::imageops::FilterType::Triangle)
    };
    let rgba = img.into_rgba8();
    let (iw, ih) = rgba.dimensions();
    Some(Thumbnail {
        pixels: SharedPixelBuffer::clone_from_slice(rgba.as_raw(), iw, ih),
        width: w,
        height: h,
    })
}

/// Pareil, pour une image collée (pixels RGBA).
pub fn thumbnail_rgba(w: usize, h: usize, rgba: &[u8], scale: f32) -> Option<Thumbnail> {
    let img = image::ImageBuffer::<image::Rgba<u8>, &[u8]>::from_raw(w as u32, h as u32, rgba)?;
    let (width, height) = display_size(w as f32, h as f32);
    let (pw, ph) = pixels(width, height, scale);
    let small = image::imageops::resize(&img, pw, ph, image::imageops::FilterType::Triangle);
    Some(Thumbnail { pixels: SharedPixelBuffer::clone_from_slice(small.as_raw(), pw, ph), width, height })
}

/// Pixels réels d'une vignette de `w` × `h` points.
fn pixels(w: f32, h: f32, scale: f32) -> (u32, u32) {
    let scale = if scale.is_finite() && scale > 0.0 { scale.min(4.0) } else { 1.0 };
    (((w * scale).round() as u32).max(1), ((h * scale).round() as u32).max(1))
}

/// Taille d'affichage (points) d'une image de `w` × `h` pixels.
pub fn display_size(w: f32, h: f32) -> (f32, f32) {
    if w <= 0.0 || h <= 0.0 {
        return (SHOW_MAX_W, SHOW_MAX_W * 0.75);
    }
    let scale = (SHOW_MAX_W / w).min(SHOW_MAX_H / h).min(1.0);
    ((w * scale).max(40.0), (h * scale).max(40.0))
}

/// Extension d'après le type MIME (jamais d'après le nom donné par l'expéditeur).
pub fn ext_for_mime(mime: &str) -> &'static str {
    match mime {
        "image/jpeg" | "image/jpg" => "jpg",
        "image/png" => "png",
        "image/gif" => "gif",
        "image/webp" => "webp",
        "image/heic" => "heic",
        "image/heif" => "heif",
        "image/bmp" => "bmp",
        "video/mp4" => "mp4",
        "video/3gpp" => "3gp",
        "video/webm" => "webm",
        "video/quicktime" => "mov",
        "audio/mpeg" | "audio/mp3" => "mp3",
        "audio/mp4" | "audio/aac" => "m4a",
        "audio/amr" => "amr",
        "audio/ogg" => "ogg",
        "audio/wav" | "audio/x-wav" => "wav",
        "application/pdf" => "pdf",
        "text/plain" => "txt",
        "text/vcard" | "text/x-vcard" => "vcf",
        _ => "bin",
    }
}

/// Type MIME d'un fichier à envoyer, d'après son extension.
pub fn mime_for_path(p: &Path) -> &'static str {
    let ext = p.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    match ext.as_str() {
        "jpg" | "jpeg" => "image/jpeg",
        "png" => "image/png",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "heic" => "image/heic",
        "bmp" => "image/bmp",
        "mp4" => "video/mp4",
        "3gp" => "video/3gpp",
        "webm" => "video/webm",
        "mov" => "video/quicktime",
        "mp3" => "audio/mpeg",
        "m4a" | "aac" => "audio/mp4",
        "amr" => "audio/amr",
        "ogg" => "audio/ogg",
        "wav" => "audio/wav",
        "pdf" => "application/pdf",
        "txt" => "text/plain",
        "vcf" => "text/vcard",
        _ => "application/octet-stream",
    }
}

/// Ouvert directement par l'application de Windows : seulement des types sans danger.
/// Les autres fichiers ne peuvent qu'être enregistrés.
pub fn can_open(mime: &str) -> bool {
    // Extension connue seulement : jamais un « .bin » que Windows ne saurait pas ouvrir.
    ext_for_mime(mime) != "bin"
        && (mime.starts_with("image/")
        || mime.starts_with("video/")
        || mime.starts_with("audio/")
        || matches!(mime, "application/pdf" | "text/plain"))
}

/// Nom de fichier sans chemin ni caractère interdit, avec l'extension du type MIME.
pub fn safe_file_name(name: &str, mime: &str) -> String {
    // Dernier élément du chemin, sans extension (pas Path::file_stem : « a:b » y serait un lecteur).
    let last = name.rsplit(['/', '\\']).next().unwrap_or("");
    let base = match last.rfind('.') {
        Some(i) if i > 0 => &last[..i],
        _ => last,
    };
    let mut clean: String = base
        .chars()
        .filter(|c| !c.is_control() && !"<>:\"/\\|?*".contains(*c))
        .take(80)
        .collect();
    clean = clean.trim().trim_matches('.').to_string();
    if clean.is_empty() {
        clean = "piece-jointe".into();
    }
    // Noms réservés de Windows (« CON.jpg » ne désigne pas un fichier).
    let upper = clean.to_ascii_uppercase();
    let reserved = matches!(upper.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (upper.len() == 4
            && (upper.starts_with("COM") || upper.starts_with("LPT"))
            && upper.as_bytes()[3].is_ascii_digit());
    if reserved {
        clean.insert(0, '_');
    }
    format!("{clean}.{}", ext_for_mime(mime))
}

/// Dossier des fichiers ouverts (copies temporaires).
#[cfg(windows)]
pub fn temp_dir() -> PathBuf {
    std::env::temp_dir().join("RCSTalk")
}
#[cfg(target_os = "linux")]
pub use crate::win::temp_dir;

/// Efface les copies de fichiers ouverts : au démarrage, en quittant et à la dissociation.
/// Un fichier encore ouvert et verrouillé est laissé pour la fois suivante.
pub fn clear_temp_files() {
    clear_files(&temp_dir());
}

/// Efface les fichiers placés directement dans `dir`, puis le dossier s'il est vide. Ne suit
/// aucun lien et ne descend pas dans les sous-dossiers : RCSTalk n'en crée pas.
fn clear_files(dir: &Path) {
    if !std::fs::symlink_metadata(dir).is_ok_and(|m| m.is_dir()) {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for e in entries.flatten() {
        if e.file_type().is_ok_and(|t| t.is_file()) {
            let _ = std::fs::remove_file(e.path());
        }
    }
    let _ = std::fs::remove_dir(dir);
}

/// Nom d'un fichier choisi ici, sans son dossier.
pub fn file_name(p: &Path) -> String {
    p.file_name().map_or_else(|| "file".into(), |n| n.to_string_lossy().into_owned())
}

/// Pourquoi un fichier déposé sur la fenêtre ne peut pas partir (`None` : il peut).
pub fn cannot_send(p: &Path) -> Option<String> {
    use crate::i18n::trf;
    let name = file_name(p);
    match std::fs::metadata(p) {
        Ok(m) if m.is_dir() => Some(trf("{}: folders cannot be sent.", &[&name])),
        Ok(m) if m.len() > SEND_MAX_BYTES => {
            Some(trf("{}: file too large (more than {} MB).", &[&name, &(SEND_MAX_BYTES >> 20)]))
        }
        Ok(_) => None,
        Err(e) => Some(format!("{name} ({e})")),
    }
}

/// « Map.pdf · 2,4 Mo », ou « 3 fichiers · 5,1 Mo ».
pub fn files_label(files: &[std::path::PathBuf]) -> String {
    let bytes: u64 = files.iter().filter_map(|f| std::fs::metadata(f).ok()).map(|m| m.len()).sum();
    let size = size_label(bytes as i64);
    let what = match files {
        [one] => file_name(one),
        many => crate::i18n::trf("{} files", &[&many.len()]),
    };
    if size.is_empty() { what } else { format!("{what} · {size}") }
}

/// « 1,2 Mo » / « 340 Ko » ; vide si la taille est inconnue.
pub fn size_label(bytes: i64) -> String {
    if bytes <= 0 {
        return String::new();
    }
    let b = bytes as f64;
    let (v, unit) = if b >= 1024.0 * 1024.0 {
        (b / 1024.0 / 1024.0, crate::i18n::tr("MB"))
    } else {
        ((b / 1024.0).max(1.0), crate::i18n::tr("KB"))
    };
    let s = if v >= 10.0 { format!("{v:.0}") } else { format!("{v:.1}") };
    let s = if crate::i18n::tr(".") == "," { s.replace('.', ",") } else { s };
    format!("{s} {unit}")
}

/// Copie un code à usage unique : ni l'historique de Windows (Win+V), ni sa synchronisation entre
/// appareils ne le gardent.
#[cfg(windows)]
pub fn copy_code(code: &str) {
    use arboard::SetExtWindows;
    if let Ok(mut cb) = arboard::Clipboard::new() {
        let _ = cb.set().exclude_from_history().exclude_from_cloud().text(code.to_string());
    }
}

/// Copie un code à usage unique : marqué comme un mot de passe, l'historique de KDE ne le garde pas.
#[cfg(target_os = "linux")]
pub fn copy_code(code: &str) {
    use arboard::SetExtLinux;
    if let Ok(mut cb) = arboard::Clipboard::new() {
        let _ = cb.set().exclude_from_history().text(code.to_string());
    }
}

/// Le texte copié n'est qu'un code (« 482913 », « G-482 913 »), et non un message ou un lien.
pub fn only_a_code(text: &str) -> bool {
    text.chars().count() <= 12
        && text.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == ' ')
        // (Neuf chiffres et plus : un numéro de téléphone.)
        && (3..=8).contains(&text.chars().filter(char::is_ascii_digit).count())
}

/// Contenu du presse-papiers mis de côté : chaque format avec ses octets, dans l'ordre. Mise en
/// forme, « couper » de l'Explorateur et exclusions de l'historique (mots de passe) sont des
/// formats comme les autres : tout revient tel quel.
#[cfg(windows)]
pub struct Kept(Vec<(u32, Vec<u8>)>);

/// Au-delà, on ne met pas de côté.
#[cfg(windows)]
const KEPT_MAX: usize = 256 << 20;

/// Presse-papiers ouvert, refermé à la fin. Une autre application peut le tenir un instant.
#[cfg(windows)]
struct OpenedClipboard;

#[cfg(windows)]
impl OpenedClipboard {
    fn new() -> Option<Self> {
        use windows_sys::Win32::System::DataExchange::OpenClipboard;
        for _ in 0..10 {
            if unsafe { OpenClipboard(std::ptr::null_mut()) } != 0 {
                return Some(Self);
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        None
    }
}

#[cfg(windows)]
impl Drop for OpenedClipboard {
    fn drop(&mut self) {
        unsafe { windows_sys::Win32::System::DataExchange::CloseClipboard() };
    }
}

/// Formats dont le contenu n'est pas un bloc de mémoire (images GDI, palettes, formats privés).
/// Windows refait lui-même l'image à partir de `CF_DIB`.
#[cfg(windows)]
fn not_memory(format: u32) -> bool {
    // CF_BITMAP, CF_METAFILEPICT, CF_PALETTE, CF_ENHMETAFILE, puis CF_OWNERDISPLAY…CF_GDIOBJLAST.
    matches!(format, 2 | 3 | 9 | 14 | 0x80..=0x8E | 0x200..=0x3FF)
}

/// Numéro d'un format désigné par son nom.
#[cfg(windows)]
fn named_format(name: &str) -> u32 {
    let name: Vec<u16> = name.encode_utf16().chain([0]).collect();
    // SAFETY : chaîne terminée par un zéro, valable pendant l'appel.
    unsafe { windows_sys::Win32::System::DataExchange::RegisterClipboardFormatW(name.as_ptr()) }
}

/// Met de côté ce que contient le presse-papiers. `None` : illisible pour l'instant, trop gros,
/// ou rien que l'on saurait remettre.
#[cfg(windows)]
pub fn keep_clipboard() -> Option<Kept> {
    use windows_sys::Win32::System::DataExchange::{EnumClipboardFormats, GetClipboardData};
    use windows_sys::Win32::System::Memory::{GlobalLock, GlobalSize, GlobalUnlock};
    // Propres à l'application d'où vient la copie : périmés dès qu'elle est remplacée.
    let stale = ["DataObject", "Ole Private Data"].map(named_format);
    // « Pas dans l'historique, ni dans le nuage » : leur seule présence, ou un zéro, le dit.
    let private = [
        "ExcludeClipboardContentFromMonitorProcessing",
        "CanIncludeInClipboardHistory",
        "CanUploadToCloudClipboard",
    ]
    .map(named_format);
    let _open = OpenedClipboard::new()?;
    let (mut kept, mut total, mut skipped, mut format) = (Vec::new(), 0, false, 0);
    loop {
        format = unsafe { EnumClipboardFormats(format) };
        if format == 0 {
            break;
        }
        if not_memory(format) || stale.contains(&format) {
            skipped = true;
            continue;
        }
        // SAFETY : hors des formats écartés, c'est un bloc de mémoire globale, qui reste valable
        // tant que le presse-papiers est ouvert ; il est lu dans les limites de sa taille.
        unsafe {
            let data = GetClipboardData(format);
            let size = if data.is_null() { 0 } else { GlobalSize(data) };
            let from = if size == 0 { std::ptr::null_mut() } else { GlobalLock(data) };
            if from.is_null() {
                // Posé vide par certains gestionnaires de mots de passe.
                if private.contains(&format) {
                    kept.push((format, vec![0; 4]));
                }
                skipped = true;
                continue;
            }
            total += size;
            if total <= KEPT_MAX {
                kept.push((format, std::slice::from_raw_parts(from as *const u8, size).to_vec()));
            }
            GlobalUnlock(data);
        }
        if total > KEPT_MAX {
            return None;
        }
    }
    (!kept.is_empty() || !skipped).then_some(Kept(kept))
}

/// Remet dans le presse-papiers ce qui avait été mis de côté.
#[cfg(windows)]
pub fn restore_clipboard(kept: Kept) {
    use windows_sys::Win32::Foundation::GlobalFree;
    use windows_sys::Win32::System::DataExchange::{EmptyClipboard, SetClipboardData};
    use windows_sys::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock};
    let Some(_open) = OpenedClipboard::new() else { return };
    // SAFETY : chaque bloc est alloué à la taille copiée ; Windows en devient propriétaire si
    // `SetClipboardData` réussit, sinon il est libéré ici.
    unsafe {
        EmptyClipboard();
        for (format, bytes) in kept.0 {
            let data = GlobalAlloc(GMEM_MOVEABLE, bytes.len());
            if data.is_null() {
                continue;
            }
            let to = GlobalLock(data);
            if !to.is_null() {
                std::ptr::copy_nonoverlapping(bytes.as_ptr(), to as *mut u8, bytes.len());
                GlobalUnlock(data);
            }
            if to.is_null() || SetClipboardData(format, data).is_null() {
                GlobalFree(data);
            }
        }
    }
}

/// Copie un texte dans le presse-papiers.
pub fn copy_text(text: &str) {
    if let Ok(mut cb) = arboard::Clipboard::new() {
        let _ = cb.set_text(text.to_string());
    }
}

/// Copie une image entière dans le presse-papiers. Faux : format non lu (HEIC), ou
/// presse-papiers occupé.
pub fn copy_image(bytes: &[u8]) -> bool {
    let Some(img) = decode(bytes) else { return false };
    let rgba = img.into_rgba8();
    let (w, h) = rgba.dimensions();
    let data = arboard::ImageData { width: w as usize, height: h as usize, bytes: rgba.into_raw().into() };
    arboard::Clipboard::new().is_ok_and(|mut cb| cb.set_image(data).is_ok())
}

/// Texte du presse-papiers.
#[cfg(windows)]
pub fn clipboard_text() -> Option<String> {
    arboard::Clipboard::new().ok()?.get_text().ok()
}

/// Dernier texte sélectionné à la souris ou au clavier, dans n'importe quelle application : sous
/// X11, il se lit sans passer par le presse-papiers.
#[cfg(target_os = "linux")]
pub fn selected_text() -> Option<String> {
    use arboard::GetExtLinux;
    arboard::Clipboard::new().ok()?.get().clipboard(arboard::LinuxClipboardKind::Primary).text().ok()
}

/// Vide le presse-papiers ; faux s'il n'a pas pu l'être.
#[cfg(windows)]
pub fn clear_clipboard() -> bool {
    arboard::Clipboard::new().is_ok_and(|mut cb| cb.clear().is_ok())
}

/// Page de recherche pour un texte sélectionné (300 caractères au plus).
pub fn search_url(text: &str) -> Option<String> {
    let q: String = text.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(300).collect();
    if q.is_empty() {
        return None;
    }
    reqwest::Url::parse_with_params("https://www.google.com/search", &[("q", q.as_str())])
        .ok()
        .map(String::from)
}

/// Adresses web d'un message, dans l'ordre et sans doublon : les liens de sa bulle.
pub fn web_links(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut rest = text;
    while let Some((_, end, target)) = next_link(rest) {
        if !target.starts_with(COPY_LINK) && !out.contains(&target) {
            out.push(target);
        }
        rest = &rest[end..];
    }
    out
}

/// Petit aperçu (128 pixels au plus de côté) d'une image RGBA, pour la confirmation avant
/// envoi.
pub fn preview(w: usize, h: usize, rgba: &[u8]) -> slint::Image {
    let Some(img) = image::ImageBuffer::<image::Rgba<u8>, &[u8]>::from_raw(w as u32, h as u32, rgba) else {
        return slint::Image::default();
    };
    let scale = (128.0 / w.max(h).max(1) as f32).min(1.0);
    let (pw, ph) = (((w as f32 * scale).round() as u32).max(1), ((h as f32 * scale).round() as u32).max(1));
    let small = image::imageops::thumbnail(&img, pw, ph);
    slint::Image::from_rgba8(SharedPixelBuffer::clone_from_slice(small.as_raw(), pw, ph))
}

/// Image du presse-papiers, en RGBA : (largeur, hauteur, pixels).
pub fn clipboard_image() -> Option<(usize, usize, Vec<u8>)> {
    let mut cb = arboard::Clipboard::new().ok()?;
    let img = cb.get_image().ok()?;
    Some((img.width, img.height, img.bytes.into_owned()))
}

/// Le presse-papiers contient du texte (prioritaire sur une image copiée avec lui).
/// Simple question à Windows, sans lire le contenu.
#[cfg(windows)]
pub fn clipboard_has_text() -> bool {
    use windows_sys::Win32::System::DataExchange::IsClipboardFormatAvailable;
    const CF_TEXT: u32 = 1;
    const CF_UNICODETEXT: u32 = 13;
    unsafe { IsClipboardFormatAvailable(CF_UNICODETEXT) != 0 || IsClipboardFormatAvailable(CF_TEXT) != 0 }
}

#[cfg(target_os = "linux")]
pub fn clipboard_has_text() -> bool {
    arboard::Clipboard::new().is_ok_and(|mut cb| cb.get_text().is_ok())
}

/// Le presse-papiers contient une image (sans la lire).
#[cfg(windows)]
pub fn clipboard_has_image() -> bool {
    use windows_sys::Win32::System::DataExchange::IsClipboardFormatAvailable;
    const CF_BITMAP: u32 = 2;
    const CF_DIB: u32 = 8;
    const CF_DIBV5: u32 = 17;
    unsafe {
        IsClipboardFormatAvailable(CF_DIB) != 0
            || IsClipboardFormatAvailable(CF_DIBV5) != 0
            || IsClipboardFormatAvailable(CF_BITMAP) != 0
    }
}

/// Ici, le savoir oblige à la lire : `clipboard_image`, appelée juste après, le dira.
#[cfg(target_os = "linux")]
pub fn clipboard_has_image() -> bool {
    true
}

/// Libellé d'une pièce jointe qui n'est pas une image : « photo.pdf · 340 Ko »,
/// « Vidéo · 3,2 Mo », « Réception… ».
pub fn file_label(m: &gmessages_proto::Media, pending: bool) -> String {
    use crate::i18n::tr;
    if pending {
        return tr("Receiving…").into();
    }
    let mime = m.mime_type();
    let name = Path::new(&m.file_name)
        .file_name()
        .and_then(|n| n.to_str())
        .map(|n| n.chars().filter(|c| !c.is_control()).collect::<String>())
        .filter(|n| !n.trim().is_empty())
        .unwrap_or_else(|| {
            if mime.starts_with("video/") {
                tr("Video")
            } else if mime.starts_with("audio/") {
                tr("Audio")
            } else {
                tr("File")
            }
            .into()
        });
    let size = size_label(m.size);
    if size.is_empty() { name } else { format!("{name} · {size}") }
}

/// Chemin libre dans le dossier temporaire : « nom.ext », sinon « nom (2).ext »…
pub fn free_temp_path(file_name: &str) -> PathBuf {
    let dir = temp_dir();
    let p = Path::new(file_name);
    let stem = p.file_stem().and_then(|s| s.to_str()).unwrap_or("piece-jointe");
    let ext = p.extension().and_then(|s| s.to_str()).unwrap_or("bin");
    let mut path = dir.join(file_name);
    let mut n = 2;
    while path.exists() && n < 1000 {
        path = dir.join(format!("{stem} ({n}).{ext}"));
        n += 1;
    }
    path
}

/// RGBA → PNG, pour envoyer une image collée.
pub fn encode_png(w: usize, h: usize, rgba: &[u8]) -> Option<Vec<u8>> {
    let buf = image::ImageBuffer::<image::Rgba<u8>, &[u8]>::from_raw(w as u32, h as u32, rgba)?;
    let mut out = std::io::Cursor::new(Vec::new());
    buf.write_to(&mut out, image::ImageFormat::Png).ok()?;
    Some(out.into_inner())
}

/// Début des liens qui copient au lieu d'ouvrir (e-mails et numéros de téléphone).
pub const COPY_LINK: &str = "rcstalk-copy:";

/// Texte d'une bulle : les adresses web deviennent des liens qui s'ouvrent, les e-mails
/// et numéros de téléphone des liens qui se copient ; le reste est pris tel quel (aucune
/// mise en forme Markdown venant du message).
pub fn styled_body(text: &str) -> slint::StyledText {
    // Sans lien, pas de Markdown à fabriquer ni à relire.
    if next_link(text).is_none() {
        return slint::StyledText::from_plain_text(text);
    }
    slint::StyledText::from_markdown(&body_markdown(text)).unwrap_or_else(|_| slint::StyledText::from_plain_text(text))
}

/// Markdown d'une bulle : tout échappé sauf les liens.
fn body_markdown(text: &str) -> String {
    text
        .split('\n')
        .map(|line| {
            let mut out = String::new();
            // Espaces de tête : insécables, sinon quatre espaces feraient un bloc de code.
            let trimmed = line.trim_start_matches(' ');
            for _ in 0..line.len() - trimmed.len() {
                out.push('\u{a0}');
            }
            let mut rest = trimmed;
            while let Some((start, end, target)) = next_link(rest) {
                escape_into(&mut out, &rest[..start]);
                out.push('[');
                escape_into(&mut out, &rest[start..end]);
                out.push_str("](<");
                out.push_str(&target);
                out.push_str(">)");
                rest = &rest[end..];
            }
            escape_into(&mut out, rest);
            out
        })
        // Un paragraphe par ligne : les retours à la ligne du message sont gardés.
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// Premier lien du texte : (début, fin) en octets et cible. Une adresse web passe avant un
/// e-mail ou un numéro qui commence au même endroit ou plus loin (un @ dans une adresse).
fn next_link(s: &str) -> Option<(usize, usize, String)> {
    let url = find_url(s);
    let contact = crate::codes::find_contact(s);
    match (url, contact) {
        (Some((a, b)), Some((c, _, _))) if a <= c => Some((a, b, s[a..b].to_string())),
        (_, Some((c, d, v))) => Some((c, d, format!("{COPY_LINK}{v}"))),
        (Some((a, b)), None) => Some((a, b, s[a..b].to_string())),
        (None, None) => None,
    }
}

fn escape_into(out: &mut String, s: &str) {
    for c in s.chars() {
        if c.is_ascii_punctuation() {
            out.push('\\');
        }
        out.push(c);
    }
}

/// Première adresse http(s) ou www. du texte : (début, fin) en octets. Un faux départ
/// (« www. » seul, « http:// » collé à un mot) n'empêche pas de trouver la suivante.
fn find_url(s: &str) -> Option<(usize, usize)> {
    // Toute adresse contient un point : sans lui, pas de copie en minuscules.
    if !s.contains('.') {
        return None;
    }
    let lower = s.to_ascii_lowercase();
    let mut from = 0;
    while from < s.len() {
        let start = ["https://", "http://", "www."]
            .iter()
            .filter_map(|p| lower[from..].find(p).map(|i| from + i))
            .min()?;
        if let Some(found) = url_at(s, start) {
            return Some(found);
        }
        // Au caractère suivant (les adresses ne commencent que par de l'ASCII).
        from = start + 1;
    }
    None
}

/// L'adresse qui commence à `start`, si elle est valable.
fn url_at(s: &str, start: usize) -> Option<(usize, usize)> {
    if start > 0 && s[..start].ends_with(|c: char| c.is_alphanumeric()) {
        return None;
    }
    let tail = &s[start..];
    let mut end = tail
        .find(|c: char| c.is_whitespace() || "<>\"".contains(c))
        .unwrap_or(tail.len());
    // Ponctuation de fin de phrase, et parenthèse fermante sans ouvrante.
    while end > 0 {
        let last = tail[..end].chars().last().unwrap();
        let unbalanced = last == ')' && tail[..end].matches('(').count() < tail[..end].matches(')').count();
        if ".,;:!?'".contains(last) || unbalanced {
            end -= last.len_utf8();
        } else {
            break;
        }
    }
    let url = &tail[..end];
    if url.len() <= "https://".len() || !url[4..].contains('.') {
        return None;
    }
    Some((start, start + end))
}

/// Adresse à ouvrir dans le navigateur : http ou https seulement.
pub fn web_url(link: &str) -> Option<String> {
    let l = link.trim();
    let lower = l.to_ascii_lowercase();
    if lower.starts_with("https://") || lower.starts_with("http://") {
        Some(l.to_string())
    } else if lower.starts_with("www.") {
        Some(format!("https://{l}"))
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Mise de côté puis remise : le texte, sa mise en forme et l'exclusion de l'historique
    /// reviennent à l'octet près. (Sans presse-papiers disponible, rien à vérifier.)
    #[test]
#[cfg(windows)]
    fn presse_papiers_remis() {
        use arboard::SetExtWindows;
        let Some(before) = keep_clipboard() else { return };
        let Ok(mut cb) = arboard::Clipboard::new() else { return };
        if cb.set().exclude_from_history().html("<b>gras</b>", Some("gras")).is_err() {
            return;
        }
        drop(cb);
        let first = keep_clipboard().expect("lisible").0;
        assert!(first.len() >= 3, "texte, HTML et exclusion : {}", first.len());
        assert!(clear_clipboard());
        restore_clipboard(Kept(first.clone()));
        assert_eq!(clipboard_text().as_deref(), Some("gras"));
        let again = keep_clipboard().expect("lisible").0;
        for f in &first {
            assert!(again.contains(f), "format {} perdu", f.0);
        }
        restore_clipboard(before);
    }

    #[test]
    fn codes_copies() {
        for t in ["482913", "G-482 913", "376", "AB12CD3"] {
            assert!(only_a_code(t), "{t}");
        }
        for t in ["", "OK", "12", "https://ex.fr/123", "Rendez-vous 1234", "06 12 34 56 78", "0612345678"] {
            assert!(!only_a_code(t), "{t}");
        }
    }

    #[test]
    fn fichiers_deposes() {
        let _langue = crate::i18n::test_lock();
        let dir = std::env::temp_dir().join(format!("rcstalk-test-depot-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (a, b) = (dir.join("a.txt"), dir.join("b.txt"));
        std::fs::write(&a, vec![b'x'; 2048]).unwrap();
        std::fs::write(&b, vec![b'x'; 1024]).unwrap();
        assert_eq!(cannot_send(&a), None);
        assert!(cannot_send(&dir).is_some_and(|e| e.ends_with("folders cannot be sent.")));
        assert!(cannot_send(&dir.join("absent")).is_some());
        assert_eq!(files_label(std::slice::from_ref(&a)), "a.txt · 2.0 KB");
        assert_eq!(files_label(&[a.clone(), b.clone()]), "2 files · 3.0 KB");
        for f in [&a, &b] {
            std::fs::remove_file(f).unwrap();
        }
        std::fs::remove_dir(&dir).unwrap();
    }

    #[test]
    fn adresses() {
        let t = "Voir https://exemple.fr/a?b=1. Et (www.test.org) ok";
        let (s, e) = find_url(t).unwrap();
        assert_eq!(&t[s..e], "https://exemple.fr/a?b=1");
        let rest = &t[e..];
        let (s2, e2) = find_url(rest).unwrap();
        assert_eq!(&rest[s2..e2], "www.test.org");
        assert!(find_url("rien ici").is_none());
        assert!(find_url("xhttp://a.b").is_none());
        // Faux départ, puis une vraie adresse.
        let t = "voir www. puis https://exemple.fr/x et xwww.a.fr";
        let (s3, e3) = find_url(t).unwrap();
        assert_eq!(&t[s3..e3], "https://exemple.fr/x");
        let t = "info@www.test puis www.exemple.fr";
        let (s4, e4) = find_url(t).unwrap();
        assert_eq!(&t[s4..e4], "www.exemple.fr");
        assert_eq!(web_url("www.a.fr").as_deref(), Some("https://www.a.fr"));
        assert!(web_url("file:///c:/x").is_none());
        assert!(web_url("javascript:alert(1)").is_none());
    }

    #[test]
    fn liens_a_copier() {
        let t = "Voir https://a.fr/x, www.exemple.fr et https://a.fr/x ; écrire à c@d.fr ou au 06 12 34 56 78";
        assert_eq!(web_links(t), ["https://a.fr/x", "www.exemple.fr"]);
        assert!(web_links("rien ici, ni 06 12 34 56 78").is_empty());
    }

    #[test]
    fn recherche_web() {
        let u = search_url("  12 rue\ndes Lilas & co  ").unwrap();
        assert_eq!(u, "https://www.google.com/search?q=12+rue+des+Lilas+%26+co");
        assert!(search_url(" \n ").is_none());
        // Un texte sélectionné ne peut pas devenir autre chose qu'une recherche.
        assert!(search_url("file:///c:/x.exe").unwrap().starts_with("https://www.google.com/search?q="));
    }

    #[test]
    fn noms_de_fichiers() {
        assert_eq!(safe_file_name("..\\..\\evil.exe", "image/jpeg"), "evil.jpg");
        assert_eq!(safe_file_name("", "application/pdf"), "piece-jointe.pdf");
        assert_eq!(safe_file_name("a:b*c.png", "image/png"), "abc.png");
        assert_eq!(safe_file_name("CON.jpg", "image/jpeg"), "_CON.jpg");
        assert_eq!(safe_file_name("lpt1", "application/pdf"), "_lpt1.pdf");
        assert_eq!(safe_file_name("console", "image/png"), "console.png");
        assert!(!can_open("application/x-msdownload"));
        assert!(can_open("image/png"));
    }

    #[test]
    fn copies_effacees() {
        let dir = std::env::temp_dir().join(format!("rcstalk-test-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("sous-dossier")).unwrap();
        for f in ["a.jpg", "b (2).pdf", "ouvert.mp4", "sous-dossier/garde.txt"] {
            std::fs::write(dir.join(f), "x").unwrap();
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            // Verrouillé, comme par un lecteur vidéo : laissé, sans empêcher le reste.
            let open = std::fs::OpenOptions::new().read(true).share_mode(1).open(dir.join("ouvert.mp4")).unwrap();
            clear_files(&dir);
            assert!(!dir.join("a.jpg").exists() && !dir.join("b (2).pdf").exists());
            assert!(dir.join("ouvert.mp4").exists());
            drop(open);
        }
        clear_files(&dir);
        assert!(!dir.join("a.jpg").exists() && !dir.join("ouvert.mp4").exists());
        assert!(dir.join("sous-dossier/garde.txt").exists());
        std::fs::remove_dir_all(dir.join("sous-dossier")).unwrap();
        clear_files(&dir);
        assert!(!dir.exists());
        clear_files(&dir); // absent : sans effet
    }

    #[test]
    fn texte_des_bulles() {
        // Ne doit jamais échouer, Markdown ou pas dans le message.
        for t in ["# titre", "*gras* _x_ `code`", "    retrait", "1. liste\n- puce", "<b>html</b> & co", "a\n\nb", "lien https://a.fr/x_(y)"] {
            let md = body_markdown(t);
            let r = slint::StyledText::from_markdown(&md);
            assert!(r.is_ok(), "{t:?} -> {md:?} : {:?}", r.err());
        }
        // E-mails et numéros : des liens qui copient, à côté d'une adresse web.
        let md = body_markdown("Écrire à a.b@c.fr ou au 06 12 34 56 78, voir https://a.fr/x@y");
        assert!(md.contains("](<rcstalk-copy:a.b@c.fr>)"), "{md}");
        assert!(md.contains("](<rcstalk-copy:0612345678>)"), "{md}");
        assert!(md.contains("](<https://a.fr/x@y>)"), "{md}");
        assert!(slint::StyledText::from_markdown(&md).is_ok());
    }
}
