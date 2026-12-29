//! Read-only data in [`SYSTEM_SHARE`](crate::SYSTEM_SHARE).

/// A fixed subset of WebKit's `JSTests/stress` (`tools/jsc/stress.py`) and its
/// `index.txt`, which the `jsc` fixture runs (`LAZYOS_JSC=1` images).
pub const JSC_TESTS: &str = "/system/share/jsc-tests";

/// The Linux Test Project's programs, its test list and the run's
/// configuration (`tools/ltp`), which the `ltprun` fixture runs
/// (`LAZYOS_LTP=1` images).
pub const LTP: &str = "/system/share/ltp";

/// The MIME type overrides (`/etc/mime.types` syntax: `<mime> <ext>...`), read
/// by `mimed` at boot. Written by the image build.
pub const MIME_TYPES: &str = "/system/share/mime.types";

/// The desktop pictures a desktop image ships (`Aurora.jpg`, `Dunes.jpg`,
/// `LazyOS-Night.jpg`, `LazyOS-Green.jpg`; `assets/wallpapers`): Settings
/// lists this directory and LazyShell draws the one `sys/ui/wallpaper` names.
/// Written by the image build.
pub const WALLPAPERS: &str = "/system/share/wallpapers";

/// The icon themes (freedesktop Icon Theme Specification; `docs/icon-themes.md`):
/// `breeze`, `breeze-dark` and the `hicolor` fallback, one directory each with
/// its `index.theme`. The system's entry in the theme search path
/// (`$XDG_DATA_DIRS/icons` on a freedesktop system). Written by the image
/// build in desktop images (`assets/icons`, rendered by `tools/icons/breeze`).
pub const ICONS: &str = "/system/share/icons";

/// A user's own icon themes, relative to their home directory
/// (`~/.local/share/icons`), searched before [`ICONS`].
pub const USER_ICONS_SUBDIR: &str = ".local/share/icons";

/// Where fonts are installed for every user (`.ttf`/`.otf`, one level of
/// subdirectories): the Terminal offers the monospace families found here.
pub const FONTS: &str = "/system/share/fonts";

/// A user's own fonts, relative to their home directory
/// (`~/.local/share/fonts`): the Terminal offers the monospace families
/// found here too.
pub const USER_FONTS_SUBDIR: &str = ".local/share/fonts";

/// The Liberation fonts a desktop image ships (`Liberation{Sans,Serif,Mono}-
/// {Regular,Bold,Italic,BoldItalic}.ttf`, SIL OFL 1.1; `assets/fonts/liberation`),
/// metric-compatible with Arial, Times New Roman and Courier New: WebKit's
/// Fontconfig file prefers them for web pages. Written by the image build.
pub const FONTS_LIBERATION: &str = "/system/share/fonts/liberation";

/// The fonts xui apps bundle (`DroidSans{,-Bold}.ttf`, `DroidSerif-Regular.ttf`,
/// Apache-2.0, and `JetBrainsMono-Regular.ttf`, SIL OFL 1.1; `assets/fonts`), as
/// files, for programs that read their fonts at start instead of carrying them:
/// LazyVM's `lazyvm-ui` (docs/agents/lazyvm.md, LOS-02). Written by the image
/// build when it embeds LazyVM.
pub const FONTS_XUI: &str = "/system/share/fonts/xui";

/// The files [`FONTS_XUI`] holds, by name under `assets/fonts`.
pub const FONTS_XUI_FILES: [&str; 4] = [
    "DroidSans.ttf",
    "DroidSans-Bold.ttf",
    "DroidSerif-Regular.ttf",
    "JetBrainsMono-Regular.ttf",
];

/// The sample files the image ships (`hello.txt`, `notes.txt`, `testdoc.md`,
/// `writer-sample.png`, `archiver-sample.zip`, `archiver-sample.7z`,
/// `lazyos-sample.pdf`, `pkgdemo.lzp`). Written by the image build. Target (F5): `pkgdemo.lzp` is
/// replaced by real core packages.
pub const SAMPLES: &str = "/system/share/samples";

/// The Docs app's test document, opened by the Docs screenshot session.
pub const TESTDOC: &str = "/system/share/samples/testdoc.md";

/// A small picture (200 x 120 PNG) LazyWriter's screenshot session inserts
/// into a document. Written by the image build.
pub const WRITER_SAMPLE_IMAGE: &str = "/system/share/samples/writer-sample.png";

/// A small zip (a `sample/` folder: text, Markdown and a picture, made by
/// 7-Zip) the Archiver's screenshot session opens. Written by the image build.
pub const ARCHIVER_SAMPLE_ZIP: &str = "/system/share/samples/archiver-sample.zip";

/// The same `sample/` folder as a 7z (LZMA2), for the Archiver's session.
pub const ARCHIVER_SAMPLE_7Z: &str = "/system/share/samples/archiver-sample.7z";

/// A six-page PDF (`tools/pdf/make_sample.py`) the PDF Viewer's screenshot
/// session opens (docs/pdf-reader-plan.md). Written by the image build.
pub const PDF_SAMPLE: &str = "/system/share/samples/lazyos-sample.pdf";

/// A five-second Motion JPEG AVI (`tools/video/make_sample.py`) the Video
/// Player's screenshot session opens (docs/video-player-plan.md).
pub const VIDEO_SAMPLE: &str = "/system/share/samples/lazyos-sample.avi";

/// The NES Player's sample cartridge (`tools/nes/make_sample.py`): an original
/// NROM homebrew the welcome screen offers, so the app has something to run
/// before the user brings a ROM. Written by the image build.
pub const NES_SAMPLE: &str = "/system/share/samples/lazyos-sample.nes";

/// The sample package (the Counter demo), installed with
/// `pkgctl install /system/share/samples/pkgdemo.lzp`.
pub const PKGDEMO: &str = "/system/share/samples/pkgdemo.lzp";

/// The Doom package (`org.lazy.doom`, `LAZYOS_DOOM=1` images): a user
/// package, copied to the user's home (the ramfs `/transient` is too small
/// for its 10 MiB) and installed from there with `pkgctl install`.
/// Written by the image build.
pub const DOOM_LZP: &str = "/system/share/samples/doom.lzp";

/// The emusic package (`org.lazy.emusic`, `LAZYOS_EMUSIC=1` images): a user
/// package, copied to the user's home and installed from there with
/// `pkgctl install`, like [`DOOM_LZP`]. Written by the image build.
pub const EMUSIC_LZP: &str = "/system/share/samples/emusic.lzp";

/// The Quake package (`org.lazy.quake`, `LAZYOS_QUAKE=1` images): a user
/// package, copied to the user's home (the ramfs `/transient` is too small
/// for its 18 MiB) and installed from there with `pkgctl install`, like
/// [`DOOM_LZP`]. Written by the image build.
pub const QUAKE_LZP: &str = "/system/share/samples/quake.lzp";

/// The SRB2Kart package (`org.lazy.srb2kart`, `LAZYOS_SRB2KART=1` images):
/// the engine only, a user package copied to the user's home and installed
/// from there with `pkgctl install`, like [`DOOM_LZP`]. Written by the image
/// build.
pub const SRB2KART_LZP: &str = "/system/share/samples/srb2kart.lzp";

/// SRB2Kart's game data (`srb2.srb`, `*.kart`) and `CREDITS.txt`
/// (`LAZYOS_SRB2KART=1` images): fetched from Kart Krew's release at build
/// time, one read-only copy shared by every user, not part of the package.
/// Written by the image build (`build_support/srb2kart_embed.rs`).
pub const SRB2KART_DATA: &str = "/system/share/srb2kart";

/// The development-run test package (`org.lazy.test.lrdev`, issue #529): the
/// LazyRAD IDE with `develop = true`, built by `tools/lazyrad/devtest.py` and
/// embedded in `LAZYOS_LAZYRAD=1` images when it was built.
pub const LRDEV_TEST_LZP: &str = "/system/share/samples/lrdev-test.lzp";

/// The LazyRAD MOD player package (`org.lazy.modplayer`,
/// `LAZYOS_MODPLAYER=1` images): a user package, copied to the user's home
/// and installed from there with `pkgctl install`, like [`DOOM_LZP`].
/// Written by the image build.
pub const MODPLAYER_LZP: &str = "/system/share/samples/modplayer.lzp";

/// The full licence notice of the Lucide icons every xui app draws (ISC, and
/// MIT for the icons Lucide took from Feather), which their terms require to
/// travel with every copy; Settings -> About points to it. Written by the
/// image build (`assets/licenses`).
pub const LUCIDE_LICENSE: &str = "/system/share/licenses/LICENSE-Lucide.txt";

/// The cargo sample workspace (`tools/selfhost/cargo-hello`, a library with
/// unit tests and a program using it), copied somewhere writable and built
/// with `cargo` on LazyOS. Written by the image build (`LAZYOS_RUSTC=1`
/// images, docs/self-hosting-plan.md SH1).
pub const CARGO_SAMPLE: &str = "/system/share/samples/cargo-hello";

/// The `lazyrad` sample projects (`LAZYRAD_SAMPLES`), one directory each.
/// Written by the image build (`LAZYOS_LAZYRAD=1` images).
pub const LAZYRAD_SAMPLES: &str = "/system/share/lazyrad";

/// The terminfo database the Terminal's child shell finds through
/// `TERMINFO_DIRS` (ncurses layout: `<dir>/<first letter>/<name>`). Written by
/// the image build.
pub const TERMINFO: &str = "/system/share/terminfo";

/// The one entry shipped: `xterm-256color`, trimmed to what the Terminal
/// implements (`assets/terminfo/xterm-256color.src`, compiled by
/// `libs/terminfo` at build time), which `TERM=xterm-256color` names.
pub const TERMINFO_XTERM_256COLOR: &str = "/system/share/terminfo/x/xterm-256color";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn data_lives_in_system_share() {
        for path in [
            MIME_TYPES,
            WALLPAPERS,
            FONTS_LIBERATION,
            SAMPLES,
            LAZYRAD_SAMPLES,
            SRB2KART_DATA,
            LUCIDE_LICENSE,
        ] {
            assert!(path.starts_with(crate::SYSTEM_SHARE), "{path}");
        }
        for path in [
            TESTDOC,
            WRITER_SAMPLE_IMAGE,
            ARCHIVER_SAMPLE_ZIP,
            ARCHIVER_SAMPLE_7Z,
            PDF_SAMPLE,
            VIDEO_SAMPLE,
            PKGDEMO,
            DOOM_LZP,
            EMUSIC_LZP,
            QUAKE_LZP,
            SRB2KART_LZP,
            LRDEV_TEST_LZP,
            MODPLAYER_LZP,
        ] {
            assert!(path.starts_with(SAMPLES), "{path}");
        }
    }
}
