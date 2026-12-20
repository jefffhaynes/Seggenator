//! Prompts: debugging workflows a person starts from their MCP client.

use std::collections::BTreeMap;

/// One prompt.
#[derive(Clone, Copy, Debug)]
pub struct PromptDef {
    /// Name.
    pub name: &'static str,
    /// Title for people.
    pub title: &'static str,
    /// What it does.
    pub description: &'static str,
    /// Arguments: name, description, required.
    pub arguments: &'static [(&'static str, &'static str, bool)],
    /// The text, with `{argument}` placeholders.
    pub template: &'static str,
}

/// Every prompt.
pub const PROMPTS: &[PromptDef] = &[
    PromptDef {
        name: "triage_hard_fault",
        title: "Triage a hard fault",
        description: "Find out why the firmware crashed, down to the line and the bad value, and propose a fix.",
        arguments: &[(
            "image",
            "Path of the firmware ELF, if the session has none loaded yet.",
            false,
        )],
        template: "The firmware on the target crashes. Find the cause and propose a fix.\n\
\n\
1. Call status. If there is no session, call probes_list and session_open{image_clause}.\n\
2. If the core is not already stopped on a fault, call run_until with {{\"until\": [{{\"fault\": true}}], \"timeout_ms\": 30000}}. If it times out, ask me how to trigger the crash.\n\
3. Call diagnose_fault. Read the causes, the faulting line and the stacked registers.\n\
4. Look at the faulting source line. Use inspect on each variable and pointer it uses, and backtrace with locals for the callers' arguments.\n\
5. Call rtt_query with \"before:last-fault,2s\" to see what the firmware logged just before.\n\
6. Explain the cause in two or three sentences, naming the line and the bad value, and propose a code change. Do not flash anything until I agree.",
    },
    PromptDef {
        name: "bring_up_board",
        title: "Bring up a new board",
        description: "Check that a new board powers up, answers on SWD, takes firmware and runs.",
        arguments: &[
            ("image", "Path of the firmware ELF to flash.", true),
            ("chip", "Chip name, if auto-detection fails.", false),
        ],
        template: "Bring up a new board and get the firmware at {image} running.\n\
\n\
1. Call probes_list. Check VTREF: near 0 V means the board is unpowered, so stop and tell me.\n\
2. Call session_open with {{\"image\": \"{image}\"{chip_arg}}}. If it fails, follow the error's hint and tell me what you tried.\n\
3. Call chip_info and check the memory map against what the firmware expects.\n\
4. Call flash with {{\"then\": \"run_to_main\"}}.\n\
5. Call run_until with {{\"until\": [{{\"fault\": true}}, {{\"rtt\": {{\"match\": \"ERR\"}}}}], \"timeout_ms\": 5000}} and read the first RTT lines with rtt_read.\n\
6. Report: VTREF, chip, flash result, and whether the firmware runs and logs as expected.",
    },
    PromptDef {
        name: "find_stack_overflow",
        title: "Find a stack overflow",
        description: "Check whether a stack overflow explains the misbehaviour, and which function uses the most stack.",
        arguments: &[],
        template: "Check whether the firmware overflows a stack.\n\
\n\
1. Call status; open a session if there is none.\n\
2. Halt the core and call registers for sp, msp and psp. Use symbol_lookup for the stack symbols the linker defines (such as _estack, __StackTop, __StackLimit, _sstack) and compare.\n\
3. If the stack region is painted (for example with 0xA5 or 0xCC), use memory_read on it and find the lowest address still painted: that is the high-water mark.\n\
4. If a fault is involved, call diagnose_fault: a stacked frame below the stack limit, or a fault address just below it, points to an overflow.\n\
5. Call backtrace with locals and look for large local arrays or deep recursion.\n\
6. Report the stack size, the high-water mark, the deepest call chain you found, and what to change.",
    },
    PromptDef {
        name: "explain_recent_logs",
        title: "Explain the recent logs",
        description: "Summarise what the firmware logged recently, and what changed.",
        arguments: &[(
            "seconds",
            "How far back to look, in seconds. Default 30.",
            false,
        )],
        template: "Explain what the firmware has been doing over the last {seconds} seconds.\n\
\n\
1. Call rtt_summary with {{\"since\": \"-{seconds}s\"}} for rates and notable changes.\n\
2. Call rtt_query with \"level>=warn since:-{seconds}s\" for warnings and errors, and rtt_read for the latest lines.\n\
3. Call record_query with {{\"since\": \"-{seconds}s\"}} for resets, halts and calls made in that time.\n\
4. Tell me in a short paragraph what happened, in order, and anything that looks wrong.",
    },
];

/// Renders `prompt` with `args`, filling defaults for missing optional arguments.
pub fn render(prompt: &PromptDef, args: &BTreeMap<String, String>) -> Result<String, String> {
    for (name, _, required) in prompt.arguments {
        if *required && args.get(*name).is_none_or(|v| v.is_empty()) {
            return Err(format!(
                "the {} prompt needs the argument {name}",
                prompt.name
            ));
        }
    }
    let image = args.get("image").cloned().unwrap_or_default();
    let image_clause = if image.is_empty() {
        String::new()
    } else {
        format!(" with {{\"image\": \"{image}\"}}")
    };
    let chip_arg = args
        .get("chip")
        .filter(|c| !c.is_empty())
        .map(|c| format!(", \"chip\": \"{c}\""))
        .unwrap_or_default();
    let seconds = args
        .get("seconds")
        .and_then(|s| s.parse::<u32>().ok())
        .unwrap_or(30)
        .to_string();
    Ok(prompt
        .template
        .replace("{image_clause}", &image_clause)
        .replace("{image}", &image)
        .replace("{chip_arg}", &chip_arg)
        .replace("{seconds}", &seconds)
        .replace("{{", "{")
        .replace("}}", "}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prompts_render_without_leftover_placeholders() {
        let mut args = BTreeMap::new();
        args.insert("image".to_owned(), "build/fw.elf".to_owned());
        for p in PROMPTS {
            let text = render(p, &args).unwrap();
            for placeholder in ["{image", "{seconds", "{chip", "{{"] {
                assert!(!text.contains(placeholder), "{}: {text}", p.name);
            }
        }
    }

    #[test]
    fn required_arguments_are_enforced() {
        let p = PROMPTS.iter().find(|p| p.name == "bring_up_board").unwrap();
        assert!(render(p, &BTreeMap::new()).is_err());
    }
}
