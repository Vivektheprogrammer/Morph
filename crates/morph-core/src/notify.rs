//! Native Windows toast notifications.

/// The script is a constant: titles and bodies usually contain filenames, which
/// are untrusted, so they are passed as environment variables and never become
/// part of the PowerShell source.
#[cfg(windows)]
const TOAST_SCRIPT: &str = r#"[Windows.UI.Notifications.ToastNotificationManager, Windows.UI.Notifications, ContentType = WindowsRuntime] | Out-Null;
$template = [Windows.UI.Notifications.ToastTemplateType]::ToastText02;
$xml = [Windows.UI.Notifications.ToastNotificationManager]::GetTemplateContent($template);
$textNodes = $xml.GetElementsByTagName('text');
$textNodes.Item(0).AppendChild($xml.CreateTextNode($env:MORPH_TOAST_TITLE)) | Out-Null;
$textNodes.Item(1).AppendChild($xml.CreateTextNode($env:MORPH_TOAST_BODY)) | Out-Null;
$toast = [Windows.UI.Notifications.ToastNotification]::new($xml);
$notifier = [Windows.UI.Notifications.ToastNotificationManager]::CreateToastNotifier('Morph');
$notifier.Show($toast);
"#;

/// Shows a toast without blocking the caller. Failures are ignored.
pub fn send_notification(title: &str, body: &str) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x08000000;

        let _ = std::process::Command::new("powershell.exe")
            .creation_flags(CREATE_NO_WINDOW)
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-WindowStyle",
                "Hidden",
                "-Command",
                TOAST_SCRIPT,
            ])
            .env("MORPH_TOAST_TITLE", title)
            .env("MORPH_TOAST_BODY", body)
            .spawn();
    }

    #[cfg(not(windows))]
    let _ = (title, body);
}
