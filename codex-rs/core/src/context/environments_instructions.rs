use codex_protocol::protocol::ENVIRONMENTS_INSTRUCTIONS_CLOSE_TAG;
use codex_protocol::protocol::ENVIRONMENTS_INSTRUCTIONS_OPEN_TAG;

use super::ContextualUserFragment;
use codex_protocol::models::ContentItem;
use codex_protocol::models::ContentItemKind;
use codex_protocol::models::input_text;

pub(crate) struct EnvironmentsInstructions;

#[cfg(target_os = "trueos")]
pub(super) const TRUEOS_GUIDANCE_HEADING: &str = "## Local TRUEOS tools";

impl ContextualUserFragment for EnvironmentsInstructions {
    fn content_kind(&self) -> ContentItemKind {
        ContentItemKind("environments.instructions".to_string())
    }

    fn role(&self) -> &'static str {
        "developer"
    }

    fn markers(&self) -> (&'static str, &'static str) {
        Self::type_markers()
    }

    fn type_markers() -> (&'static str, &'static str) {
        (
            ENVIRONMENTS_INSTRUCTIONS_OPEN_TAG,
            ENVIRONMENTS_INSTRUCTIONS_CLOSE_TAG,
        )
    }

    fn body(&self) -> ContentItem {
        let body = "\n## Execution environments\n\
Execution environments are separate machines or workspaces with their own files, shell, and installed capabilities. `<environment_context>` lists the environments selected for this task.\n\
\n\
An environment marked `starting` is not yet usable. Its files, commands, AGENTS.md instructions, skills, plugins, and MCP tools may become available when startup completes.\n\
\n\
Wait only when the current task needs that environment. Continue using tools that are already available for unrelated work.\n"
            .to_string();
        #[cfg(target_os = "trueos")]
        let body = format!(
            "{body}\n{TRUEOS_GUIDANCE_HEADING}\n\
- For native commands and app launches, call `help` for the live AppDB/Shell3 names, then `exec_command` with the exact name; use `write_stdin` for follow-up input until exit.\n\
- For ordinary files use `list_directory`, `file_info`, `read_file`, `write_file`, and `copy_file`. Paths resolve against the selected environment cwd; host checkout paths may be absent.\n\
- For open TRUEOS apps or desktop UI, call `spirit` with `action=windows`, then `action=observe` with the target `window_id`, then `pointer`, `type`, or `key` and observe again to verify.\n\
- Use collaboration tools only when parallel agents would clearly help the task.\n"
        );
        input_text(body)
    }
}
