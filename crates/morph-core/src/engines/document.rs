use crate::error::{MorphError, Result};
use crate::output::{OutputManager, OutputOptions};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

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
    fn convert_with_msword(input_path: &Path, staging_output: &Path) -> Result<()> {
        // Paths are passed as environment variables, never spliced into the
        // script: a filename may contain quotes or `$(...)`.
        let in_path = input_path.to_string_lossy();
        let out_path = staging_output.to_string_lossy();

        // PowerShell COM script to convert DOCX -> PDF with full formatting fidelity
        const PS_SCRIPT: &str = r#"$ErrorActionPreference = 'Stop';
$word = New-Object -ComObject Word.Application;
$word.Visible = $false;
$word.DisplayAlerts = 0;
try {
    $doc = $word.Documents.Open($env:MORPH_DOC_INPUT);
    if ($null -eq $doc) {
        throw "Could not open document '$env:MORPH_DOC_INPUT'";
    }
    $doc.ExportAsFixedFormat($env:MORPH_DOC_OUTPUT, 17);
    $doc.Close([ref]$false);
} finally {
    $word.Quit();
    [System.Runtime.InteropServices.Marshal]::ReleaseComObject($word) | Out-Null;
}
"#;

        #[cfg(windows)]
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x08000000;

        let mut cmd = Command::new("powershell.exe");
        #[cfg(windows)]
        cmd.creation_flags(CREATE_NO_WINDOW);

        let output = cmd
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-WindowStyle",
                "Hidden",
                "-Command",
                PS_SCRIPT,
            ])
            .env("MORPH_DOC_INPUT", in_path.trim_start_matches(r"\\?\"))
            .env("MORPH_DOC_OUTPUT", out_path.trim_start_matches(r"\\?\"))
            .output()?;

        if !output.status.success() {
            let err = String::from_utf8_lossy(&output.stderr);
            return Err(MorphError::PdfError(format!(
                "Microsoft Word conversion failed: {}",
                err.trim()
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
}
