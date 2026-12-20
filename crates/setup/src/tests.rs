//! Tests work in unique temp directories only; they never touch the real Desktop
//! or Start Menu. The Recycle Bin round trip is `#[ignore]`d: run it explicitly with
//! `cargo test -p cum-setup -- --ignored`.

use super::*;
use std::process::Command;
use std::time::{Duration, Instant};
use windows::Win32::UI::Shell::IShellLinkW;

struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> TempDir {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path =
            std::env::temp_dir().join(format!("cum-setup-{name}-{}-{nanos}", std::process::id()));
        fs::create_dir_all(&path).unwrap();
        TempDir(full_path(&path))
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn rgba_png(width: u32, height: u32, pixel: impl Fn(u32, u32) -> [u8; 4]) -> Vec<u8> {
    let mut data = Vec::new();
    for y in 0..height {
        for x in 0..width {
            data.extend_from_slice(&pixel(x, y));
        }
    }
    let mut out = Vec::new();
    let mut encoder = png::Encoder::new(&mut out, width, height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().unwrap();
    writer.write_image_data(&data).unwrap();
    writer.finish().unwrap();
    out
}

fn decode_rgba(png_bytes: &[u8]) -> (u32, u32, Vec<u8>) {
    let decoder = png::Decoder::new(std::io::BufReader::new(std::io::Cursor::new(png_bytes)));
    let mut reader = decoder.read_info().unwrap();
    let mut buffer = vec![0; reader.output_buffer_size().unwrap()];
    let frame = reader.next_frame(&mut buffer).unwrap();
    assert_eq!(frame.color_type, png::ColorType::Rgba);
    buffer.truncate(frame.buffer_size());
    (frame.width, frame.height, buffer)
}

/// Fields of a saved shortcut: (target, arguments, working dir, description, icon, icon index, show cmd).
fn shortcut_fields(path: &Path) -> (String, String, String, String, String, i32, i32) {
    let _com = ComScope::enter().unwrap();
    let file = wide(path.as_os_str());
    unsafe {
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).unwrap();
        link.cast::<IPersistFile>()
            .unwrap()
            .Load(PCWSTR(file.as_ptr()), STGM_READ)
            .unwrap();
        let mut buffer = vec![0u16; 32768];
        link.GetPath(&mut buffer, std::ptr::null_mut(), 0).unwrap();
        let target = from_wide(&buffer);
        link.GetArguments(&mut buffer).unwrap();
        let arguments = from_wide(&buffer);
        link.GetWorkingDirectory(&mut buffer).unwrap();
        let directory = from_wide(&buffer);
        link.GetDescription(&mut buffer).unwrap();
        let description = from_wide(&buffer);
        let mut index = -1;
        link.GetIconLocation(&mut buffer, &mut index).unwrap();
        let icon = from_wide(&buffer);
        let show = link.GetShowCmd().unwrap().0;
        (target, arguments, directory, description, icon, index, show)
    }
}

fn fake_exe(dir: &Path) -> PathBuf {
    let exe = dir.join("app").join("codex-usage-monitor.exe");
    fs::create_dir_all(exe.parent().unwrap()).unwrap();
    fs::write(&exe, b"MZ placeholder").unwrap();
    exe
}

fn notepad() -> PathBuf {
    PathBuf::from(std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into()))
        .join(r"System32\notepad.exe")
}

fn write_foreign(path: &Path) {
    let _com = ComScope::enter().unwrap();
    let target = notepad();
    write_shortcut(path, &target, "", target.parent().unwrap(), &target).unwrap();
}

fn write_legacy(path: &Path, root: &Path) {
    let _com = ComScope::enter().unwrap();
    let wscript = notepad().with_file_name("wscript.exe");
    let arguments = format!(
        "\"{}\" \"C:\\Program Files\\PowerShell\\7\\pwsh.exe\" 9335",
        root.join(r"scripts\launch-codex-monitor-hidden.vbs")
            .display()
    );
    write_shortcut(path, &wscript, &arguments, root, &wscript).unwrap();
}

#[test]
fn black_icon_keeps_alpha_and_blackens_colour() {
    let source = rgba_png(32, 32, |x, y| [255, 200, 100, ((x * 8 + y) % 256) as u8]);
    let ico = icon::black_icon(&source).unwrap();
    assert_eq!(&ico[0..6], &[0, 0, 1, 0, 1, 0]);
    assert_eq!(ico[6], 32);
    assert_eq!(ico[7], 32);
    assert_eq!(u16::from_le_bytes([ico[10], ico[11]]), 1);
    assert_eq!(u16::from_le_bytes([ico[12], ico[13]]), 32);
    let length = u32::from_le_bytes(ico[14..18].try_into().unwrap()) as usize;
    assert_eq!(u32::from_le_bytes(ico[18..22].try_into().unwrap()), 22);
    assert_eq!(ico.len(), 22 + length);
    let (width, height, pixels) = decode_rgba(&ico[22..]);
    assert_eq!((width, height), (32, 32));
    for (i, pixel) in pixels.as_chunks::<4>().0.iter().enumerate() {
        let (x, y) = (i as u32 % 32, i as u32 / 32);
        assert_eq!(*pixel, [0, 0, 0, ((x * 8 + y) % 256) as u8]);
    }
}

#[test]
fn black_icon_size_rules() {
    let big = icon::black_icon(&rgba_png(256, 256, |_, _| [255, 255, 255, 255])).unwrap();
    assert_eq!((big[6], big[7]), (0, 0), "256 px is written as 0");
    assert!(icon::black_icon(&rgba_png(16, 16, |_, _| [1, 2, 3, 4])).is_some());
    assert!(icon::black_icon(&rgba_png(8, 8, |_, _| [0; 4])).is_none());
    assert!(icon::black_icon(&rgba_png(257, 257, |_, _| [0; 4])).is_none());
    assert!(icon::black_icon(&rgba_png(32, 48, |_, _| [0; 4])).is_none());
    assert!(icon::black_icon(b"not a png at all").is_none());
}

#[test]
fn black_icon_without_alpha_is_opaque() {
    let mut out = Vec::new();
    let mut encoder = png::Encoder::new(&mut out, 16, 16);
    encoder.set_color(png::ColorType::Rgb);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().unwrap();
    writer.write_image_data(&[255; 16 * 16 * 3]).unwrap();
    writer.finish().unwrap();
    let ico = icon::black_icon(&out).unwrap();
    let (_, _, pixels) = decode_rgba(&ico[22..]);
    assert!(pixels
        .as_chunks::<4>()
        .0
        .iter()
        .all(|p| *p == [0, 0, 0, 255]));
}

#[test]
fn install_creates_and_overwrites_own_shortcut() {
    let temp = TempDir::new("install");
    let exe = fake_exe(&temp.0);
    let desktop = temp.0.join("desktop");
    let programs = temp.0.join("programs");
    let source = temp.0.join("logo.png");
    fs::write(&source, rgba_png(64, 64, |_, _| [255, 255, 255, 128])).unwrap();
    let cache = temp.0.join("cache").join("icon.ico");
    let missing = temp.0.join("missing.png");

    let created = install_shortcuts(
        &exe,
        &[desktop.clone(), programs.clone()],
        &[missing, source.clone()],
        &cache,
        &notepad(),
    )
    .unwrap();
    assert_eq!(
        created,
        vec![desktop.join(SHORTCUT_NAME), programs.join(SHORTCUT_NAME)]
    );
    assert!(icon::is_usable_icon(&cache));
    for shortcut in &created {
        let (target, arguments, directory, description, icon, index, show) =
            shortcut_fields(shortcut);
        assert!(
            target.eq_ignore_ascii_case(&exe.to_string_lossy()),
            "{target}"
        );
        assert_eq!(arguments, "");
        assert!(directory.eq_ignore_ascii_case(&exe.parent().unwrap().to_string_lossy()));
        assert_eq!(description, DESCRIPTION);
        assert!(
            icon.eq_ignore_ascii_case(&cache.to_string_lossy()),
            "{icon}"
        );
        assert_eq!(index, 0);
        assert_eq!(show, SW_SHOWNORMAL.0);
        assert!(is_own_shortcut(shortcut, &exe));
    }

    // Our own shortcut is overwritten in place (nothing goes to the Recycle Bin);
    // the valid cached icon is reused.
    fs::remove_file(&source).unwrap();
    let again = install_shortcuts(
        &exe,
        std::slice::from_ref(&desktop),
        &[],
        &cache,
        &notepad(),
    )
    .unwrap();
    assert_eq!(again, vec![desktop.join(SHORTCUT_NAME)]);
    assert!(shortcut_fields(&again[0])
        .4
        .eq_ignore_ascii_case(&cache.to_string_lossy()));
}

#[test]
fn install_falls_back_to_exe_icon() {
    let temp = TempDir::new("fallback");
    let exe = fake_exe(&temp.0);
    let bad = temp.0.join("bad.png");
    fs::write(&bad, rgba_png(20, 30, |_, _| [0; 4])).unwrap();
    let cache = temp.0.join("icon.ico");
    let fallback = notepad();
    let created = install_shortcuts(&exe, &[temp.0.join("d")], &[bad], &cache, &fallback).unwrap();
    assert!(!cache.exists());
    let (_, _, _, _, icon, index, _) = shortcut_fields(&created[0]);
    assert!(
        icon.eq_ignore_ascii_case(&fallback.to_string_lossy()),
        "{icon}"
    );
    assert_eq!(index, 0);
}

#[test]
fn ownership_rules() {
    let temp = TempDir::new("owner");
    let exe = fake_exe(&temp.0);
    let foreign = temp.0.join("foreign.lnk");
    write_foreign(&foreign);
    assert!(!is_own_shortcut(&foreign, &exe));

    let legacy = temp.0.join("legacy.lnk");
    write_legacy(&legacy, &temp.0.join("old-install"));
    assert!(is_own_shortcut(&legacy, &exe));

    let ours = temp.0.join("ours.lnk");
    {
        let _com = ComScope::enter().unwrap();
        let upper = PathBuf::from(exe.to_string_lossy().to_uppercase());
        write_shortcut(&ours, &upper, "", &temp.0, &exe).unwrap();
    }
    assert!(
        is_own_shortcut(&ours, &exe),
        "target compare is case-insensitive"
    );
    assert!(!is_own_shortcut(&ours, &temp.0.join("other.exe")));

    let not_a_link = temp.0.join("text.lnk");
    fs::write(&not_a_link, b"plain text").unwrap();
    assert!(!is_own_shortcut(&not_a_link, &exe));
    assert!(!is_own_shortcut(&temp.0.join("missing.lnk"), &exe));
}

#[test]
fn remove_deletes_only_our_shortcuts() {
    let temp = TempDir::new("remove");
    let exe = fake_exe(&temp.0);
    let mine = temp.0.join("mine");
    let theirs = temp.0.join("theirs");
    install_shortcuts(
        &exe,
        std::slice::from_ref(&mine),
        &[],
        &temp.0.join("icon.ico"),
        &notepad(),
    )
    .unwrap();
    let legacy = mine.join(LEGACY_SHORTCUT_NAMES[1]);
    write_legacy(&legacy, &temp.0.join("old"));
    fs::create_dir_all(&theirs).unwrap();
    write_foreign(&theirs.join(SHORTCUT_NAME));
    write_foreign(&theirs.join(LEGACY_SHORTCUT_NAMES[0]));

    let removed =
        remove_shortcuts(&exe, &[mine.clone(), theirs.clone(), temp.0.join("absent")]).unwrap();
    assert_eq!(removed, vec![mine.join(SHORTCUT_NAME), legacy.clone()]);
    assert!(!mine.join(SHORTCUT_NAME).exists());
    assert!(!legacy.exists());
    assert!(theirs.join(SHORTCUT_NAME).exists());
    assert!(theirs.join(LEGACY_SHORTCUT_NAMES[0]).exists());
}

#[test]
fn recycle_bin_rejects_missing_file() {
    let temp = TempDir::new("missing");
    assert!(move_to_recycle_bin(&temp.0.join("nothing-here.lnk")).is_err());
}

/// Replaces a foreign `ChatGPT.lnk` (one uniquely named temp directory, so one
/// Recycle Bin item), then restores that item out of the Recycle Bin into a temp
/// folder and deletes the restored copy normally. Never empties the Recycle Bin.
#[test]
#[ignore = "touches the Recycle Bin; run with --ignored"]
fn foreign_shortcut_goes_to_recycle_bin_and_back() {
    let temp = TempDir::new("recycle");
    let exe = fake_exe(&temp.0);
    let desktop = temp.0.join("desktop");
    fs::create_dir_all(&desktop).unwrap();
    let shortcut = desktop.join(SHORTCUT_NAME);
    write_foreign(&shortcut);
    let original = fs::read(&shortcut).unwrap();

    install_shortcuts(
        &exe,
        std::slice::from_ref(&desktop),
        &[],
        &temp.0.join("icon.ico"),
        &notepad(),
    )
    .unwrap();
    assert!(is_own_shortcut(&shortcut, &exe), "replaced by ours");

    let restore = temp.0.join("restored");
    fs::create_dir_all(&restore).unwrap();
    let script = r#"
$ErrorActionPreference = 'Stop'
$from = $env:CUM_SETUP_RECYCLED_FROM; $to = $env:CUM_SETUP_RESTORE_TO
$names = @($from.TrimEnd('\'), (Get-Item -LiteralPath $from).FullName.TrimEnd('\'))
$shell = New-Object -ComObject Shell.Application
$bin = $shell.Namespace(10)
$items = @($bin.Items() | Where-Object { $names -contains ([string]$_.ExtendedProperty('System.Recycle.DeletedFrom')).TrimEnd('\') })
if ($items.Count -ne 1) { throw "expected 1 recycled item from $from, found $($items.Count)" }
$shell.Namespace($to).MoveHere($items[0], 0x14)
"#;
    let status = Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-Command", script])
        .env("CUM_SETUP_RECYCLED_FROM", &desktop)
        .env("CUM_SETUP_RESTORE_TO", &restore)
        .status()
        .unwrap();
    assert!(status.success(), "restore script failed");

    let restored = restore.join(SHORTCUT_NAME);
    let deadline = Instant::now() + Duration::from_secs(10);
    while !restored.exists() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(100));
    }
    assert_eq!(
        fs::read(&restored).unwrap(),
        original,
        "the recycled file is the original shortcut"
    );
    fs::remove_file(&restored).unwrap();
}
