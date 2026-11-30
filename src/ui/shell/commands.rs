//! Requests from the command socket.

use gpui_kit::Context;

use crate::ui::shell::ShellApp;

impl ShellApp {
    /// Dispatch one local command request and send its bounded reply.
    pub(in crate::ui) fn dispatch_command_request(
        &mut self,
        command: &str,
        reply_tx: std::sync::mpsc::Sender<String>,
        cx: &mut Context<Self>,
    ) {
        if command == "launcher" {
            self.toggle_launcher_with_reply(cx, Some(reply_tx), None);
            return;
        }
        let result = match command {
            "settings" => self.toggle_settings(cx),
            _ => "error: unknown command".to_owned(),
        };
        let _ = reply_tx.send(result);
    }
}
