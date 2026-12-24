use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context as _, anyhow, bail};
use rustix::fs::{CWD, RenameFlags};

use crate::applog;

const DITTO: &str = "/usr/bin/ditto";
const CODESIGN: &str = "/usr/bin/codesign";
const OPEN: &str = "/usr/bin/open";
const PLIST_BUDDY: &str = "/usr/libexec/PlistBuddy";

/// `.app` 旁的暫存資料夾：同一個磁碟區才能交換；以點開頭，Finder 不顯示。
const TEMP_DIR: &str = ".Kurabak-update";
/// 附件解壓縮後的 `.app`。已安裝的 `.app` 可能被使用者改過名稱，不一定相同。
const NEW_APP: &str = "Kurabak.app";

/// 已安裝的 `.app` 與它旁邊的暫存資料夾。
pub struct Install {
    app: PathBuf,
    dir: PathBuf,
    download: PathBuf,
}

impl Install {
    pub fn prepare() -> anyhow::Result<Self> {
        let exe = std::env::current_exe().context("無法取得執行檔路徑")?;
        Self::at(super::bundle_of(&exe)?)
    }

    fn at(app: PathBuf) -> anyhow::Result<Self> {
        let parent = app.parent().context("無法取得 Kurabak.app 的位置")?;
        let dir = parent.join(TEMP_DIR);
        remove_dir(&dir)
            .and_then(|()| std::fs::create_dir(&dir))
            .with_context(|| format!("無法寫入「{}」", parent.display()))?;
        Ok(Self {
            download: dir.join(super::ASSET),
            app,
            dir,
        })
    }

    pub fn download_path(&self) -> &Path {
        &self.download
    }

    fn new_app(&self) -> PathBuf {
        self.dir.join(NEW_APP)
    }

    /// 解壓縮，驗證簽章與版本號，再交換一次隨即換回，確認系統允許替換 `.app`。
    pub fn check(&self, version: &semver::Version) -> anyhow::Result<()> {
        run(Command::new(DITTO)
            .args(["-x", "-k"])
            .args([&self.download, &self.dir]))
        .context("無法解壓縮新版")?;
        // codesign 會跟隨符號連結，交換則作用於連結本身；兩者必須是同一個資料夾。
        let is_dir = std::fs::symlink_metadata(self.new_app()).is_ok_and(|m| m.is_dir());
        if !is_dir {
            bail!("新版的內容不正確");
        }
        verify_same_identity(&self.app, &self.new_app())?;
        verify_version(&self.new_app(), version)?;
        self.swap()?;
        self.swap()
    }

    pub fn replace(&self) -> anyhow::Result<()> {
        let swapped = self.swap();
        self.discard();
        swapped
    }

    /// 以 `open` 啟動，系統才會將權限歸屬於新的行程；直接執行時歸屬於啟動它的舊版。
    /// `-n`：舊版仍在執行，沒有它只會叫出舊版。
    pub fn restart(&self) -> anyhow::Result<()> {
        run(Command::new(OPEN)
            .arg("-n")
            .arg(&self.app)
            .args(["--args", crate::UPDATED_ARG]))
        .map(drop)
    }

    pub fn discard(&self) {
        if let Err(e) = remove_dir(&self.dir) {
            applog::line(&format!("更新：無法刪除 {}：{e}", self.dir.display()));
        }
    }

    /// 以單一操作交換新舊 `.app`，任何時刻安裝位置都有完整的一份。
    fn swap(&self) -> anyhow::Result<()> {
        rustix::fs::renameat_with(CWD, self.new_app(), CWD, &self.app, RenameFlags::EXCHANGE)
            .map_err(|e| anyhow!("無法替換 Kurabak.app：{}", std::io::Error::from(e)))
    }
}

/// `new` 符合 `current` 的 designated requirement：同一張憑證簽章，更新後系統保留已授予的權限。
fn verify_same_identity(current: &Path, new: &Path) -> anyhow::Result<()> {
    let output = run(Command::new(CODESIGN).args(["-d", "-r-"]).arg(current))
        .context("無法讀取目前版本的簽章")?;
    let requirement =
        super::designated_requirement(&output).ok_or_else(|| anyhow!("無法讀取目前版本的簽章"))?;
    run(Command::new(CODESIGN)
        .args(["--verify", "--strict"])
        .arg(format!("-R={requirement}"))
        .arg(new))
    .map(drop)
    .map_err(|e| {
        applog::line(&format!("更新：簽章驗證失敗：{e:#}"));
        anyhow!("新版的簽章與目前版本不符")
    })
}

/// 簽章條件不含版本：以同一張憑證簽章的舊版同樣符合，因此另外比對 Release 的版本號。
fn verify_version(app: &Path, expected: &semver::Version) -> anyhow::Result<()> {
    let output = run(Command::new(PLIST_BUDDY)
        .args(["-c", "Print :CFBundleShortVersionString"])
        .arg(app.join("Contents/Info.plist")))
    .context("無法讀取新版的版本號")?;
    let actual = output.trim();
    if actual != expected.to_string() {
        bail!("新版的版本號不符：應為 v{expected}，實際為 v{actual}");
    }
    Ok(())
}

/// 執行系統工具，回傳合併的 stdout 與 stderr；結束碼不為 0 時失敗。
fn run(cmd: &mut Command) -> anyhow::Result<String> {
    let program = cmd.get_program().to_string_lossy().into_owned();
    let out = cmd
        .output()
        .with_context(|| format!("無法執行 {program}"))?;
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    if !out.status.success() {
        bail!("{program}：{}", text.trim());
    }
    Ok(text)
}

/// 刪除資料夾；本來就不存在也算成功。
fn remove_dir(dir: &Path) -> std::io::Result<()> {
    match std::fs::remove_dir_all(dir) {
        Err(e) if e.kind() != ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};

    /// 測試用 `.app` 的版本，見 [`make_app`]。
    const VERSION: semver::Version = semver::Version::new(0, 2, 0);

    /// 位於含空白與中文的路徑、名稱與預設不同的已安裝 `.app`。
    struct Fixture {
        _tmp: tempfile::TempDir,
        parent: PathBuf,
        app: PathBuf,
    }

    fn fixture() -> Fixture {
        let tmp = tempfile::tempdir().unwrap();
        let parent = tmp.path().join("備份 工具");
        let app = parent.join("我的 Kurabak.app");
        make_app(&app, "old");
        Fixture {
            _tmp: tmp,
            parent,
            app,
        }
    }

    fn sh(program: &str, args: &[&std::ffi::OsStr]) {
        let out = Command::new(program).args(args).output().unwrap();
        assert!(out.status.success(), "{program}: {out:?}");
    }

    /// ad-hoc 簽章的條件是內容的雜湊：相同的副本符合，`mark` 不同則不符合。
    fn make_app(app: &Path, mark: &str) {
        let contents = app.join("Contents");
        fs::create_dir_all(contents.join("MacOS")).unwrap();
        fs::create_dir_all(contents.join("Resources")).unwrap();
        fs::copy("/usr/bin/true", contents.join("MacOS/kurabak")).unwrap();
        fs::write(contents.join("Resources/mark"), mark).unwrap();
        fs::write(
            contents.join("Info.plist"),
            r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
<key>CFBundleExecutable</key><string>kurabak</string>
<key>CFBundleIdentifier</key><string>test.kurabak</string>
<key>CFBundleShortVersionString</key><string>0.2.0</string>
</dict></plist>"#,
        )
        .unwrap();
        sh(
            CODESIGN,
            &[
                "--force".as_ref(),
                "--sign".as_ref(),
                "-".as_ref(),
                app.as_ref(),
            ],
        );
    }

    /// 將 `app` 以 Release 附件的形式（最上層為 `Kurabak.app`）放到下載位置。
    fn deliver(app: &Path, install: &Install) {
        let tmp = tempfile::tempdir().unwrap();
        let copy = tmp.path().join(NEW_APP);
        sh(DITTO, &[app.as_ref(), copy.as_ref()]);
        sh(
            DITTO,
            &[
                "-c".as_ref(),
                "-k".as_ref(),
                "--keepParent".as_ref(),
                copy.as_ref(),
                install.download_path().as_ref(),
            ],
        );
    }

    fn mark(app: &Path) -> String {
        fs::read_to_string(app.join("Contents/Resources/mark")).unwrap()
    }

    fn inode(p: &Path) -> u64 {
        fs::metadata(p).unwrap().ino()
    }

    /// 失敗代表上次更新中途當掉後，殘留的檔案讓之後的更新都失敗或混入舊檔。
    #[::core::prelude::v1::test]
    fn at_replaces_leftover_dir() {
        let f = fixture();
        let dir = f.parent.join(TEMP_DIR);
        fs::create_dir_all(dir.join(NEW_APP)).unwrap();
        Install::at(f.app.clone()).unwrap();
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 0);
    }

    /// 失敗代表沒有寫入權限時要下載完才發現，或看不出是哪個資料夾。
    #[::core::prelude::v1::test]
    fn at_reports_unwritable_parent() {
        let f = fixture();
        fs::set_permissions(&f.parent, fs::Permissions::from_mode(0o555)).unwrap();
        let res = Install::at(f.app.clone());
        fs::set_permissions(&f.parent, fs::Permissions::from_mode(0o755)).unwrap();
        let e = format!("{:#}", res.err().unwrap());
        assert!(
            e.contains(&format!("無法寫入「{}」", f.parent.display())),
            "{e}"
        );
        assert_eq!(mark(&f.app), "old");
    }

    /// 失敗代表同一身分的新版被拒絕，或檢查之後（使用者尚未同意）已安裝的版本就被換掉。
    #[::core::prelude::v1::test]
    fn check_accepts_same_identity_and_keeps_app() {
        let f = fixture();
        let install = Install::at(f.app.clone()).unwrap();
        deliver(&f.app, &install);
        let before = inode(&f.app);
        install.check(&VERSION).unwrap();
        assert_eq!(inode(&f.app), before);
    }

    /// 失敗代表會安裝其他人簽章的程式，且更新後失去完整磁碟取用權限。
    #[::core::prelude::v1::test]
    fn check_rejects_other_signature() {
        let f = fixture();
        let install = Install::at(f.app.clone()).unwrap();
        let other = f.parent.join("other.app");
        make_app(&other, "new");
        deliver(&other, &install);
        let e = format!("{:#}", install.check(&VERSION).unwrap_err());
        assert!(e.contains("新版的簽章與目前版本不符"), "{e}");
        assert_eq!(mark(&f.app), "old");
    }

    /// 失敗代表舊版的附件誤放到較新的 Release 時會被安裝，之後又一再提示更新。
    #[::core::prelude::v1::test]
    fn check_rejects_other_version() {
        let f = fixture();
        let install = Install::at(f.app.clone()).unwrap();
        deliver(&f.app, &install);
        let before = inode(&f.app);
        let e = install.check(&semver::Version::new(0, 3, 0)).unwrap_err();
        let e = format!("{e:#}");
        assert!(
            e.contains("新版的版本號不符：應為 v0.3.0，實際為 v0.2.0"),
            "{e}"
        );
        assert_eq!(inode(&f.app), before);
    }

    /// 失敗代表損壞的下載檔被當成可用，或影響已安裝的版本。
    #[::core::prelude::v1::test]
    fn check_rejects_broken_zip() {
        let f = fixture();
        let install = Install::at(f.app.clone()).unwrap();
        fs::write(install.download_path(), "not a zip").unwrap();
        install.check(&VERSION).unwrap_err();
        assert_eq!(mark(&f.app), "old");
    }

    /// 失敗代表附件中的 `Kurabak.app` 是符號連結時仍被接受：`codesign` 驗證連結的目標，
    /// 交換的卻是連結本身，替換後「應用程式」中就沒有 Kurabak。
    #[::core::prelude::v1::test]
    fn check_rejects_symlink() {
        let f = fixture();
        let install = Install::at(f.app.clone()).unwrap();
        let tmp = tempfile::tempdir().unwrap();
        let link = tmp.path().join(NEW_APP);
        std::os::unix::fs::symlink(&f.app, &link).unwrap();
        // ditto 的來源本身是連結時會跟隨它，因此以 zip 保留連結。
        let out = Command::new("/usr/bin/zip")
            .current_dir(tmp.path())
            .args(["-q", "-y"])
            .arg(install.download_path())
            .arg(NEW_APP)
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        let e = format!("{:#}", install.check(&VERSION).unwrap_err());
        assert!(e.contains("新版的內容不正確"), "{e}");
        assert_eq!(mark(&f.app), "old");
    }

    /// 失敗代表系統不允許替換 `.app` 時檢查仍通過，使用者的作業被終止後才發現不能更新。
    #[::core::prelude::v1::test]
    fn check_fails_when_app_cannot_be_replaced() {
        let f = fixture();
        let install = Install::at(f.app.clone()).unwrap();
        deliver(&f.app, &install);
        sh("/usr/bin/chflags", &["uchg".as_ref(), f.app.as_ref()]);
        let res = install.check(&VERSION);
        sh("/usr/bin/chflags", &["nouchg".as_ref(), f.app.as_ref()]);
        let e = format!("{:#}", res.unwrap_err());
        assert!(e.contains("無法替換 Kurabak.app"), "{e}");
        assert_eq!(mark(&f.app), "old");
    }

    /// 失敗代表替換後仍是舊版、改變了使用者取的名稱，或在「應用程式」留下暫存資料夾。
    #[::core::prelude::v1::test]
    fn replace_swaps_and_removes_temp() {
        let f = fixture();
        let install = Install::at(f.app.clone()).unwrap();
        deliver(&f.app, &install);
        install.check(&VERSION).unwrap();
        let new = inode(&f.parent.join(TEMP_DIR).join(NEW_APP));
        install.replace().unwrap();
        assert_eq!(inode(&f.app), new);
        assert!(!f.parent.join(TEMP_DIR).exists());
    }

    /// 失敗代表替換失敗時「應用程式」中的 Kurabak 消失，或留下暫存資料夾。
    #[::core::prelude::v1::test]
    fn replace_without_new_app_keeps_old() {
        let f = fixture();
        let install = Install::at(f.app.clone()).unwrap();
        install.replace().unwrap_err();
        assert_eq!(mark(&f.app), "old");
        assert!(!f.parent.join(TEMP_DIR).exists());
    }

    /// 失敗代表取消更新後在「應用程式」留下暫存資料夾。
    #[::core::prelude::v1::test]
    fn discard_removes_temp() {
        let f = fixture();
        let install = Install::at(f.app.clone()).unwrap();
        install.discard();
        assert!(!f.parent.join(TEMP_DIR).exists());
        assert_eq!(mark(&f.app), "old");
    }
}
