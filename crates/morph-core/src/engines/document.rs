use crate::error::{MorphError, Result};
use crate::output::{OutputManager, OutputOptions};
use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;
#[cfg(windows)]
use std::io::{BufRead, BufReader, Read};
#[cfg(windows)]
use std::process::Stdio;
#[cfg(windows)]
use std::sync::{Arc, Mutex};
#[cfg(windows)]
use std::thread;
#[cfg(windows)]
use std::time::{Duration, Instant};

#[cfg(windows)]
const MSWORD_TIMEOUT: Duration = Duration::from_secs(90);

#[cfg(windows)]
const WORD_PID_PREFIX: &str = "MORPH_WORD_PID=";

pub struct DocumentEngine;

struct TempPathGuard {
    path: PathBuf,
    keep: bool,
}

impl TempPathGuard {
    fn new(path: PathBuf) -> Self {
        Self { path, keep: false }
    }
}

impl Drop for TempPathGuard {
    fn drop(&mut self) {
        if !self.keep && self.path.exists() {
            let _ = fs::remove_file(&self.path);
        }
    }
}

impl DocumentEngine {
    /// Checks if Microsoft Word is available via Windows COM / App Paths
    pub fn is_msword_available() -> bool {
        #[cfg(windows)]
        {
            use winreg::enums::HKEY_LOCAL_MACHINE;
            use winreg::RegKey;
            let hklm = RegKey::predef(HKEY_LOCAL_MACHINE);
            hklm.open_subkey(r"SOFTWARE\Microsoft\Windows\CurrentVersion\App Paths\winword.exe")
                .is_ok()
        }
        #[cfg(not(windows))]
        {
            false
        }
    }

    /// Checks if LibreOffice headless binary is installed
    pub fn is_libreoffice_available() -> Option<PathBuf> {
        let installed = [
            PathBuf::from(r"C:\Program Files\LibreOffice\program\soffice.exe"),
            PathBuf::from(r"C:\Program Files (x86)\LibreOffice\program\soffice.exe"),
        ];
        let exe_name = format!("soffice{}", std::env::consts::EXE_SUFFIX);
        let on_path = std::env::var_os("PATH").unwrap_or_default();

        installed
            .into_iter()
            .chain(std::env::split_paths(&on_path).map(|dir| dir.join(&exe_name)))
            .find(|path| path.is_file())
    }

    /// Converts a document (DOCX, DOC, ODT, RTF) to PDF with maximum fidelity.
    pub fn convert_to_pdf(input_path: &Path, output_options: &OutputOptions) -> Result<PathBuf> {
        // Word resolves relative paths against its own folder, not ours.
        let destination = std::path::absolute(OutputManager::resolve_destination(
            input_path,
            "pdf",
            output_options,
        )?)?;
        let parent_dir = destination.parent().unwrap_or_else(|| Path::new("."));

        let temp_filename = format!(
            ".morph-tmp-{}.pdf",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        );
        let staging_path = parent_dir.join(temp_filename);
        let mut guard = TempPathGuard::new(staging_path.clone());

        let abs_input = if let Ok(canon) = input_path.canonicalize() {
            let clean = canon
                .to_string_lossy()
                .trim_start_matches(r"\\?\")
                .to_string();
            PathBuf::from(clean)
        } else {
            input_path.to_path_buf()
        };

        if Self::is_msword_available() {
            Self::convert_with_msword(&abs_input, &staging_path)?;
        } else if let Some(soffice_path) = Self::is_libreoffice_available() {
            Self::convert_with_libreoffice(&soffice_path, &abs_input, &staging_path)?;
        } else {
            return Err(MorphError::UnsupportedFormat(
                "Document conversion requires Microsoft Word or LibreOffice to be installed locally."
                    .to_string(),
            ));
        }

        // Validate staging output
        if !staging_path.exists() {
            return Err(MorphError::ValidationFailed(format!(
                "Document engine failed to produce output for '{}'",
                destination.display()
            )));
        }

        let metadata = fs::metadata(&staging_path)?;
        if metadata.len() == 0 {
            return Err(MorphError::ValidationFailed(format!(
                "Output file for '{}' is empty (0 bytes)",
                destination.display()
            )));
        }

        // Atomic, non-destructive replacement: if this fails the previous
        // destination file is left untouched.
        OutputManager::atomic_replace_path(&staging_path, &destination)?;

        guard.keep = true;
        Ok(destination)
    }

    #[cfg(windows)]
    fn stage_clean_input_copy(input_path: &Path) -> Result<(tempfile::TempDir, PathBuf)> {
        let dir = tempfile::Builder::new().prefix(".morph-doc-").tempdir()?;
        let ext = input_path
            .extension()
            .and_then(|e| e.to_str())
            .filter(|e| !e.is_empty())
            .unwrap_or("docx");
        let clean_path = dir.path().join(format!("input.{}", ext));

        // Stream only the primary data stream (:$DATA). Unlike fs::copy / CopyFileExW,
        // this does not carry over NTFS alternate data streams such as Zone.Identifier
        // (Mark of the Web), which can trigger Protected View prompts in hidden Word.
        let mut src = File::open(input_path)?;
        let mut dst = File::create(&clean_path)?;
        io::copy(&mut src, &mut dst)?;
        drop(dst);

        Ok((dir, clean_path))
    }

    #[cfg(windows)]
    fn kill_pid_quietly(pid: u32) {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x08000000;

        let _ = Command::new("taskkill")
            .args(["/F", "/T", "/PID", &pid.to_string()])
            .creation_flags(CREATE_NO_WINDOW)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }

    #[cfg(windows)]
    fn run_powershell_with_timeout(
        mut cmd: Command,
        timeout: Duration,
    ) -> Result<(std::process::ExitStatus, String, String)> {
        cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
        let mut child = cmd.spawn()?;

        let word_pid: Arc<Mutex<Option<u32>>> = Arc::new(Mutex::new(None));
        let word_pid_reader = Arc::clone(&word_pid);

        let stdout_handle = child.stdout.take().map(|stdout| {
            thread::spawn(move || {
                let mut collected = String::new();
                let reader = BufReader::new(stdout);
                for line in reader.lines().map_while(|l| l.ok()) {
                    if let Some(rest) = line.strip_prefix(WORD_PID_PREFIX) {
                        if let Ok(pid) = rest.trim().parse::<u32>() {
                            if let Ok(mut guard) = word_pid_reader.lock() {
                                *guard = Some(pid);
                            }
                            continue;
                        }
                    }
                    if !collected.is_empty() {
                        collected.push('\n');
                    }
                    collected.push_str(&line);
                }
                collected
            })
        });

        let stderr_handle = child.stderr.take().map(|mut stderr| {
            thread::spawn(move || {
                let mut collected = String::new();
                let _ = stderr.read_to_string(&mut collected);
                collected
            })
        });

        let start = Instant::now();
        let status = loop {
            if let Some(status) = child.try_wait()? {
                break status;
            }
            if start.elapsed() >= timeout {
                let _ = child.kill();
                let _ = child.wait();
                if let Ok(guard) = word_pid.lock() {
                    if let Some(pid) = *guard {
                        Self::kill_pid_quietly(pid);
                    }
                }
                return Err(MorphError::PdfError(format!(
                    "Microsoft Word conversion timed out after {} seconds. Word may be waiting on a hidden dialog, sensitivity label, or protected view prompt.",
                    timeout.as_secs()
                )));
            }
            thread::sleep(Duration::from_millis(100));
        };

        let stdout = stdout_handle
            .and_then(|h| h.join().ok())
            .unwrap_or_default();
        let stderr = stderr_handle
            .and_then(|h| h.join().ok())
            .unwrap_or_default();

        Ok((status, stdout, stderr))
    }

    #[cfg(windows)]
    fn convert_with_msword(input_path: &Path, staging_output: &Path) -> Result<()> {
        let (_clean_dir, clean_input) = Self::stage_clean_input_copy(input_path)?;

        // Paths are passed as environment variables, never spliced into the
        // script: a filename may contain quotes or `$(...)`.
        let in_path = clean_input.to_string_lossy();
        let out_path = staging_output.to_string_lossy();

        // PowerShell COM script to convert DOCX -> PDF with full formatting fidelity.
        // Opens a clean read-only copy, disables macros/alerts, and reports the spawned
        // WINWORD.EXE PID so Rust can terminate only that instance if Word hangs.
        const PS_SCRIPT: &str = r#"$ErrorActionPreference = 'Stop';
$before = @(Get-Process -Name WINWORD -ErrorAction SilentlyContinue | Select-Object -ExpandProperty Id);
$word = $null;
$doc = $null;
try {
    $word = New-Object -ComObject Word.Application;
    $after = @(Get-Process -Name WINWORD -ErrorAction SilentlyContinue | Select-Object -ExpandProperty Id);
    $newPids = @($after | Where-Object { $before -notcontains $_ });
    if ($newPids.Count -gt 0) {
        [Console]::Out.WriteLine("MORPH_WORD_PID=$($newPids[0])");
        [Console]::Out.Flush();
    }
    $word.Visible = $false;
    $word.DisplayAlerts = 0;
    $word.AutomationSecurity = 3;
    $doc = $word.Documents.Open($env:MORPH_DOC_INPUT, $false, $true, $false);
    if ($null -eq $doc) {
        throw "Could not open document '$env:MORPH_DOC_INPUT'";
    }
    $doc.ExportAsFixedFormat($env:MORPH_DOC_OUTPUT, 17);
    $doc.Close([ref]$false);
    $doc = $null;
} finally {
    if ($null -ne $doc) {
        try { $doc.Close([ref]$false); } catch {}
    }
    if ($null -ne $word) {
        try { $word.Quit(0); } catch {}
        try { [System.Runtime.InteropServices.Marshal]::ReleaseComObject($word) | Out-Null; } catch {}
    }
}
"#;

        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x08000000;

        let mut cmd = Command::new("powershell.exe");
        cmd.creation_flags(CREATE_NO_WINDOW);
        cmd.args([
            "-NoProfile",
            "-NonInteractive",
            "-WindowStyle",
            "Hidden",
            "-Command",
            PS_SCRIPT,
        ])
        .env("MORPH_DOC_INPUT", in_path.trim_start_matches(r"\\?\"))
        .env("MORPH_DOC_OUTPUT", out_path.trim_start_matches(r"\\?\"));

        let (status, stdout, stderr) = Self::run_powershell_with_timeout(cmd, MSWORD_TIMEOUT)?;

        if !status.success() {
            let detail = if !stderr.trim().is_empty() {
                stderr.trim()
            } else {
                stdout.trim()
            };
            return Err(MorphError::PdfError(format!(
                "Microsoft Word conversion failed: {}",
                detail
            )));
        }

        Ok(())
    }

    #[cfg(not(windows))]
    fn convert_with_msword(_input_path: &Path, _staging_output: &Path) -> Result<()> {
        Err(MorphError::UnsupportedFormat(
            "Microsoft Word COM automation is only available on Windows".into(),
        ))
    }

    fn convert_with_libreoffice(
        soffice_path: &Path,
        input_path: &Path,
        staging_output: &Path,
    ) -> Result<()> {
        // LibreOffice always names its output <stem>.pdf and silently overwrites,
        // so give it a private directory where no user file can be in the way.
        let parent = staging_output
            .parent()
            .filter(|p| !p.as_os_str().is_empty());
        let work_dir = tempfile::Builder::new()
            .prefix(".morph-tmp-")
            .tempdir_in(parent.unwrap_or_else(|| Path::new(".")))?;
        #[cfg(windows)]
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x08000000;

        let mut cmd = Command::new(soffice_path);
        #[cfg(windows)]
        cmd.creation_flags(CREATE_NO_WINDOW);

        let output = cmd
            .args([
                "--headless",
                "--convert-to",
                "pdf",
                "--outdir",
                &work_dir.path().to_string_lossy(),
                &input_path.to_string_lossy(),
            ])
            .output()?;

        if !output.status.success() {
            let err = String::from_utf8_lossy(&output.stderr);
            return Err(MorphError::PdfError(format!(
                "LibreOffice conversion failed: {}",
                err.trim()
            )));
        }

        let stem = input_path.file_stem().unwrap_or_default();
        let mut produced = work_dir.path().join(stem).into_os_string();
        produced.push(".pdf");
        let produced = PathBuf::from(produced);
        if produced.exists() {
            fs::rename(produced, staging_output)?;
        }

        Ok(())
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn libreoffice_does_not_touch_existing_pdf_with_same_stem() {
        let dir = tempfile::tempdir().unwrap();
        let input = dir.path().join("report.v2.docx");
        let existing = dir.path().join("report.v2.pdf");
        let staging = dir.path().join("staging.pdf");
        fs::write(&input, "doc").unwrap();
        fs::write(&existing, "keep me").unwrap();

        // Stand-in for soffice: writes <outdir>\\report.v2.pdf (%5 is --outdir).
        let fake = dir.path().join("soffice.cmd");
        fs::write(&fake, "@echo new>\"%~5\\report.v2.pdf\"\r\n").unwrap();

        DocumentEngine::convert_with_libreoffice(&fake, &input, &staging).unwrap();

        assert_eq!(fs::read_to_string(&existing).unwrap(), "keep me");
        assert!(fs::read_to_string(&staging).unwrap().starts_with("new"));
    }

    #[test]
    fn stage_clean_input_copy_strips_zone_identifier() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("downloaded.docx");
        fs::write(&src, b"docx-payload").unwrap();

        let ads = format!("{}:Zone.Identifier", src.display());
        fs::write(&ads, "[ZoneTransfer]\r\nZoneId=3\r\n").unwrap();
        assert!(Path::new(&ads).exists());

        let (_clean_dir, clean_path) = DocumentEngine::stage_clean_input_copy(&src).unwrap();
        assert_eq!(fs::read(&clean_path).unwrap(), b"docx-payload");
        assert_eq!(clean_path.extension().and_then(|e| e.to_str()), Some("docx"));

        let clean_ads = format!("{}:Zone.Identifier", clean_path.display());
        assert!(!Path::new(&clean_ads).exists());
    }

    #[test]
    fn run_powershell_with_timeout_kills_hung_process() {
        let mut cmd = Command::new("powershell.exe");
        cmd.args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            "Start-Sleep -Seconds 30",
        ]);

        let err = DocumentEngine::run_powershell_with_timeout(cmd, Duration::from_millis(500))
            .unwrap_err();
        let msg = err.to_string();
        assert!(msg.contains("timed out"), "unexpected error: {}", msg);
    }
}
