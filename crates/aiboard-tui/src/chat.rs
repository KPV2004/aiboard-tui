use std::fs;
use std::path::Path;

use aiboard_core::guardrails::GuardrailPolicy;
use aiboard_core::{
    Goal, MemoryNodeKind, MemoryRelation, Project, Task, TaskStatus, discover_skills,
    load_attachments_prompt_block, new_id, resolve_attachment_path,
};
use aiboard_db::Database;
use aiboard_memory::GraphMemory;
use aiboard_rsi::retro::run_retrospective_for_project;
use anyhow::Result;

pub fn detect_default_verify_cmd(project_root: &Path) -> Option<&'static str> {
    if project_root.join("Cargo.toml").is_file() {
        return Some("cargo test --offline --workspace");
    }
    if project_root.join("package.json").is_file() {
        if project_root.join("pnpm-lock.yaml").is_file() {
            return Some("pnpm test");
        }
        if project_root.join("bun.lock").is_file() || project_root.join("bun.lockb").is_file() {
            return Some("bun test");
        }
        if project_root.join("yarn.lock").is_file() {
            return Some("yarn test");
        }
        return Some("npm test");
    }
    if project_root.join("pyproject.toml").is_file()
        || project_root.join("pytest.ini").is_file()
        || project_root.join("setup.cfg").is_file()
    {
        return Some("pytest");
    }
    if project_root.join("go.mod").is_file() {
        return Some("go test ./...");
    }
    None
}

pub enum ChatDispatch {
    Handled {
        reply: String,
        switched_project_id: Option<String>,
    },
    DelegateToAgent {
        prompt: String,
    },
    SpawnTerminal {
        command: String,
    },
    SpawnSubAgent {
        label: String,
        agent: String,
        model: String,
        prompt: String,
    },
    ListJobs,
    KillJob {
        job_id: String,
    },
}

/// Extracts valid `@path/to/file` mentions from chat input that exist relative to `project_root`.
pub fn extract_at_file_mentions(project_root: &Path, input: &str) -> Vec<String> {
    let mut found = Vec::new();
    for token in input.split_whitespace() {
        if let Some(rest) = token.strip_prefix('@') {
            let cleaned =
                rest.trim_matches(|c: char| matches!(c, ',' | ';' | ')' | ']' | '"' | '\''));
            if !cleaned.is_empty()
                && resolve_attachment_path(project_root, cleaned).is_some()
                && !found.iter().any(|existing| existing == cleaned)
            {
                found.push(cleaned.to_string());
            }
        }
    }
    found
}

/// Prefer an exact existing path before treating commas as separators.
pub fn attachment_batch(root: &Path, input: &str) -> Result<Vec<String>, String> {
    let input = input.trim();
    if resolve_attachment_path(root, input).is_some() {
        return Ok(vec![input.to_owned()]);
    }
    input
        .split(',')
        .map(str::trim)
        .map(|path| {
            resolve_attachment_path(root, path)
                .map(|_| path.to_owned())
                .ok_or_else(|| {
                    if path.is_empty() {
                        "(empty path)".into()
                    } else {
                        path.to_owned()
                    }
                })
        })
        .collect()
}

pub fn extend_attachments(existing: &mut Vec<String>, paths: &[String]) {
    for path in paths {
        if !existing.contains(path) {
            existing.push(path.clone());
        }
    }
}

/// Handles instant built-in project control commands (`/task`, `/project`, `/remember`,
/// `/memory`, `/attach`, `/attachments`, `/clear-files`, `/retro`, `/status`, `/help`),
/// auto-attaches inline `@file` mentions, or builds a context-rich orchestrator prompt
/// with attached files for the local Agent CLI.
#[cfg(test)]
pub fn dispatch_chat_input(
    project_root: &Path,
    db: &Database,
    active_project_id: &str,
    thread_id: Option<&str>,
    chat_attachments: &mut Vec<String>,
    raw_input: &str,
) -> Result<ChatDispatch> {
    dispatch_chat_input_filtered(
        project_root,
        db,
        active_project_id,
        thread_id,
        chat_attachments,
        raw_input,
        &[],
    )
}

pub fn dispatch_chat_input_filtered(
    project_root: &Path,
    db: &Database,
    active_project_id: &str,
    thread_id: Option<&str>,
    chat_attachments: &mut Vec<String>,
    raw_input: &str,
    excluded: &[crate::app::context_inspector::SectionKind],
) -> Result<ChatDispatch> {
    let input = raw_input.trim();

    if input == "/routing" || input.starts_with("/routing ") {
        let mut config =
            crate::routing::RoutingConfig::decode(&db.get_project_routing(active_project_id)?)?;
        let mut words = input.split_whitespace();
        let _ = words.next();
        let action = words.next().unwrap_or("show");
        let reply = match action {
            "show" => routing_help(&config),
            "on" => {
                config.enabled = true;
                db.set_project_routing(active_project_id, &config.encode()?)?;
                routing_help(&config)
            }
            "off" => {
                config.enabled = false;
                db.set_project_routing(active_project_id, &config.encode()?)?;
                routing_help(&config)
            }
            "clear" => {
                config.destinations.clear();
                db.set_project_routing(active_project_id, &config.encode()?)?;
                routing_help(&config)
            }
            "add" => {
                let provider = words.next().unwrap_or("");
                let model = words.collect::<Vec<_>>().join(" ");
                if !crate::routing::supported_provider(provider) || model.is_empty() {
                    "Usage: `/routing add <agy|claude|codex> <model>`".to_string()
                } else {
                    config.destinations.push(crate::routing::ProviderModel {
                        provider: provider.to_string(),
                        model,
                    });
                    db.set_project_routing(active_project_id, &config.encode()?)?;
                    routing_help(&config)
                }
            }
            _ => "Use `/routing [show|on|off|add <provider> <model>|clear]`. Destinations are checked in order.".to_string(),
        };
        return Ok(ChatDispatch::Handled {
            reply,
            switched_project_id: None,
        });
    }

    if let Some(raw_paths) = input.strip_prefix("/attach ") {
        let reply = match attachment_batch(project_root, raw_paths) {
            Ok(paths) => {
                extend_attachments(chat_attachments, &paths);
                format!(
                    "Chat now has {} attached file(s). Use `/attachments` to list them.",
                    chat_attachments.len()
                )
            }
            Err(path) => format!("File not found: `{path}`"),
        };
        return Ok(ChatDispatch::Handled {
            reply,
            switched_project_id: None,
        });
    }

    // Auto-attach any valid `@path` mentions found in the user's message.
    for mentioned in extract_at_file_mentions(project_root, input) {
        if !chat_attachments
            .iter()
            .any(|existing| existing == &mentioned)
        {
            chat_attachments.push(mentioned);
        }
    }

    if input == "/help" || input == "help" {
        return Ok(ChatDispatch::Handled {
            reply: "\
### Project Control Chat
- **คุยภาษาคนทั่วไปได้เลย (ไม่ต้องพิมพ์ /slash):** เช่น *\"สร้าง task จาก @SPEC.md ใช้ skill security-and-hardening\"* → AI จะแตกงานพร้อมส่งต่อไฟล์แนบที่จำเป็นไปยังการ์ดงานให้อัตโนมัติ
- `/attach <path[, path...]>` หรือพิมพ์ `@path/to/file` (หรือกด `f`) — แนบไฟล์เข้า Chat
- `/attachments` · `/clear-files` — ดูรายการไฟล์แนบ / ล้างไฟล์แนบใน Chat
- `/task <title>` — สร้างการ์ดงานด่วนแบบไม่รอ AI
- `/goal <title> | <verify_cmd>` · `/goals` — สร้าง/ดู Goal-Driven RSI Mode
- `/term <cmd>` (หรือ `/sh <cmd>`) — รันคำสั่งเทอร์มินัลใน background พร้อมดูผลสด
- `/subagent <agent> <prompt>` (หรือ `/spawn <prompt>`) — แตก sub-agent รันคู่ขนาน
- `/jobs` · `/kill <id>` — ดู/หยุดงาน background (กด `M` เปิดแผง Live Monitor)
- `/project <name> [path]` — สร้างและสลับไปโปรเจกต์ใหม่
- `/remember <lesson>` — บันทึก Lesson ลง Graph Memory (`petgraph`)
- `/memory query <topic>` · `/memory hubs` — ค้นหา 2-hop Graph Memory / ดู Hubs
- `/retro` · `/status` · `/help`"
                .to_string(),
            switched_project_id: None,
        });
    }

    if input == "/attachments" {
        let reply = if chat_attachments.is_empty() {
            "No files currently attached to Chat. Press `f`, use `/attach <path[, path...]>`, or mention `@path`."
                .to_string()
        } else {
            let mut out = format!("### Attached Files in Chat ({})\n", chat_attachments.len());
            for f in chat_attachments.iter() {
                out.push_str(&format!("- `{f}`\n"));
            }
            out
        };
        return Ok(ChatDispatch::Handled {
            reply,
            switched_project_id: None,
        });
    }

    if input == "/clear-files" {
        let count = chat_attachments.len();
        chat_attachments.clear();
        return Ok(ChatDispatch::Handled {
            reply: format!("Cleared {count} attached file(s) from Chat."),
            switched_project_id: None,
        });
    }

    if input == "/status" {
        let project = db.get_project(active_project_id)?;
        let tasks = db.list_tasks_for_project(active_project_id)?;
        let backlog = tasks
            .iter()
            .filter(|t| t.status == TaskStatus::Backlog)
            .count();
        let in_prog = tasks
            .iter()
            .filter(|t| t.status == TaskStatus::InProgress)
            .count();
        let review = tasks
            .iter()
            .filter(|t| t.status == TaskStatus::Review)
            .count();
        let done = tasks
            .iter()
            .filter(|t| t.status == TaskStatus::Done)
            .count();
        let harness = db
            .active_harness_version()?
            .map(|h| h.version_tag)
            .unwrap_or_else(|| "none".to_string());
        let graph = GraphMemory::load(db, Some(active_project_id))?;
        let proj_name = project
            .as_ref()
            .map(|p| p.name.as_str())
            .unwrap_or("default");
        let proj_path = project
            .as_ref()
            .map(|p| p.root_path.as_str())
            .unwrap_or(".");
        return Ok(ChatDispatch::Handled {
            reply: format!(
                "### Status: `{proj_name}`\n- **Path:** `{proj_path}`\n- **Tasks:** Backlog `{backlog}` · In Progress `{in_prog}` · Review `{review}` · Done `{done}`\n- **Active Harness:** `{harness}`\n- **Graph Memory:** `{}` nodes · `{}` edges",
                graph.node_count(),
                graph.edge_count()
            ),
            switched_project_id: None,
        });
    }

    if let Some(title) = input.strip_prefix("/task ") {
        let title = title.trim();
        if !title.is_empty() {
            let mut task = Task::new(title, "", "claude", "implementer");
            task.project_id = active_project_id.to_string();
            db.insert_task(&task)?;
            return Ok(ChatDispatch::Handled {
                reply: format!(
                    "Created task **`{}`** (`{}`) in **Backlog**.",
                    task.title, task.id
                ),
                switched_project_id: None,
            });
        }
    }

    if let Some(rest) = input.strip_prefix("/project ") {
        let mut parts = rest.split_whitespace();
        if let Some(name) = parts.next() {
            let path = parts
                .next()
                .map(ToString::to_string)
                .unwrap_or_else(|| project_root.join(name).to_string_lossy().to_string());
            fs::create_dir_all(&path)?;
            let proj = Project::new(name, &path);
            db.insert_project(&proj)?;
            return Ok(ChatDispatch::Handled {
                reply: format!(
                    "Created & switched to project **`{}`** (`{}`).",
                    proj.name, proj.root_path
                ),
                switched_project_id: Some(proj.id),
            });
        }
    }

    if let Some(lesson) = strip_any_prefix(
        input,
        &["/remember ", "/memory add ", "จำไว้ว่า ", "บันทึก memory "],
    ) {
        let lesson = lesson.trim();
        if !lesson.is_empty() {
            let key = new_id("lesson");
            let lesson_node = db.upsert_memory_node(
                active_project_id,
                MemoryNodeKind::Lesson,
                &key,
                lesson,
                2.0,
            )?;
            let proj_node = db.upsert_memory_node(
                active_project_id,
                MemoryNodeKind::Project,
                active_project_id,
                active_project_id,
                0.5,
            )?;
            db.insert_memory_edge(
                &lesson_node.id,
                &proj_node.id,
                MemoryRelation::AppliesTo,
                1.5,
                "chat",
            )?;
            return Ok(ChatDispatch::Handled {
                reply: format!("Saved lesson to Graph Memory: **{}**", lesson_node.label),
                switched_project_id: None,
            });
        }
    }

    if let Some(topic) = input.strip_prefix("/memory query ") {
        let topic = topic.trim();
        let graph = GraphMemory::load(db, Some(active_project_id))?;
        let pack = graph.retrieve_context(topic, 2, 6);
        let reply = if pack.items.is_empty() {
            format!("No Graph Memory matches for `{topic}`.")
        } else {
            let mut out = format!("### Graph Memory Results for `{topic}`\n");
            for item in pack.items {
                out.push_str("- ");
                out.push_str(&item);
                out.push('\n');
            }
            out
        };
        return Ok(ChatDispatch::Handled {
            reply,
            switched_project_id: None,
        });
    }

    if input == "/memory hubs" {
        let graph = GraphMemory::load(db, Some(active_project_id))?;
        let hubs = graph.top_hubs(8);
        let reply = if hubs.is_empty() {
            "Graph Memory is empty. Use `/remember <lesson>` or run tasks first.".to_string()
        } else {
            let mut out = format!(
                "### Top Graph Memory Hubs ({} nodes, {} edges)\n",
                graph.node_count(),
                graph.edge_count()
            );
            for hub in hubs {
                out.push_str(&format!(
                    "- `[{}]` {} (deg={}, score={:.1})\n",
                    hub.node.kind.as_str(),
                    hub.node.label,
                    hub.degree,
                    hub.weighted_score
                ));
            }
            out
        };
        return Ok(ChatDispatch::Handled {
            reply,
            switched_project_id: None,
        });
    }

    if input == "/jobs" {
        return Ok(ChatDispatch::ListJobs);
    }

    if let Some(id) = input.strip_prefix("/kill ") {
        let trimmed = id.trim();
        if !trimmed.is_empty() {
            return Ok(ChatDispatch::KillJob {
                job_id: trimmed.to_string(),
            });
        }
    }

    if let Some(cmd) = input
        .strip_prefix("/term ")
        .or_else(|| input.strip_prefix("/sh "))
    {
        let trimmed = cmd.trim();
        if !trimmed.is_empty() {
            return Ok(ChatDispatch::SpawnTerminal {
                command: trimmed.to_string(),
            });
        }
    }

    if let Some(rest) = input
        .strip_prefix("/subagent ")
        .or_else(|| input.strip_prefix("/spawn "))
    {
        let trimmed = rest.trim();
        if !trimmed.is_empty() {
            let default_agent = db
                .get_project_default_agent(active_project_id)
                .unwrap_or_else(|_| "agy".to_string());
            let mut parts = trimmed.splitn(2, char::is_whitespace);
            let first = parts.next().unwrap_or("");
            let second = parts.next().map(str::trim).unwrap_or("");
            let (agent, prompt) =
                if matches!(first, "claude" | "codex" | "agy") && !second.is_empty() {
                    (first.to_string(), second.to_string())
                } else {
                    (default_agent, trimmed.to_string())
                };
            let label: String = prompt.chars().take(40).collect();
            return Ok(ChatDispatch::SpawnSubAgent {
                label,
                agent,
                model: String::new(),
                prompt,
            });
        }
    }

    if input == "/goals" {
        let goals = db.list_goals_for_project(active_project_id)?;
        let reply = if goals.is_empty() {
            "No Goals registered for this project yet. Use `/goal <title> | <verify_cmd>` or press `G` on Board."
                .to_string()
        } else {
            let mut out = format!("### Project Goals ({})\n", goals.len());
            for g in goals.iter().take(10) {
                out.push_str(&format!(
                    "- `{}` **[{}]** v{} · iter {}/{} — **{}** (`{}`)\n",
                    g.id,
                    g.status.as_str(),
                    g.state_version,
                    g.current_iteration,
                    g.budget.max_iterations,
                    g.title,
                    g.verify_cmd
                ));
            }
            out.push_str("\nPress `V` on Board to Review / Resume / Approve, or run `aiboard goal run <id>`.");
            out
        };
        return Ok(ChatDispatch::Handled {
            reply,
            switched_project_id: None,
        });
    }

    if let Some(rest) = input.strip_prefix("/goal ") {
        let parts: Vec<&str> = rest.split('|').map(str::trim).collect();
        let title = parts.first().copied().unwrap_or("");
        if title.is_empty() {
            return Ok(ChatDispatch::Handled {
                reply: "Usage: `/goal <title> | <verify_cmd>` (verify_cmd auto-detects from project files)"
                    .to_string(),
                switched_project_id: None,
            });
        }
        let verify_cmd = parts
            .get(1)
            .copied()
            .filter(|s| !s.is_empty())
            .or_else(|| detect_default_verify_cmd(project_root))
            .unwrap_or("");
        let default_agent = db
            .get_project_default_agent(active_project_id)
            .unwrap_or_else(|_| "agy".to_string());
        let goal = Goal::new(
            active_project_id,
            title,
            title,
            verify_cmd,
            default_agent,
            String::new(),
        );
        db.insert_goal(&goal)?;
        let verify_display = if goal.verify_cmd.trim().is_empty() {
            "Not configured (edit on Board with V → e or set `manual`)"
        } else {
            goal.verify_cmd.as_str()
        };
        return Ok(ChatDispatch::Handled {
            reply: format!(
                "Created Goal `{}` — **{}** (`verify: {}`, status: `pending`).\n\
                 Switch to Board (`1`) and press `V` → `r` to start the RSI loop, or run `aiboard goal run {}`.",
                goal.id, goal.title, verify_display, goal.id
            ),
            switched_project_id: None,
        });
    }

    if input == "/retro" {
        let created = run_retrospective_for_project(
            project_root,
            db,
            active_project_id,
            GuardrailPolicy::default(),
        )?;
        let reply = if created.is_empty() {
            "Retro complete: no new recurring failure patterns (`>= 2`) outside cooldown."
                .to_string()
        } else {
            let mut out = format!("Retro queued **{}** `[RSI]` proposal(s):\n", created.len());
            for prop in created {
                out.push_str(&format!(
                    "- `{}` — {} (`{}`)\n",
                    prop.id, prop.title, prop.target_path
                ));
            }
            out
        };
        return Ok(ChatDispatch::Handled {
            reply,
            switched_project_id: None,
        });
    }

    let context = build_chat_prompt(
        project_root,
        db,
        active_project_id,
        thread_id,
        chat_attachments,
        input,
        excluded,
    )?;
    Ok(ChatDispatch::DelegateToAgent {
        prompt: context.prompt,
    })
}

pub struct ChatPromptContext {
    pub prompt: String,
    pub sections: Vec<crate::app::context_inspector::ContextSection>,
}

pub fn build_chat_prompt(
    project_root: &Path,
    db: &Database,
    active_project_id: &str,
    thread_id: Option<&str>,
    chat_attachments: &[String],
    input: &str,
    excluded: &[crate::app::context_inspector::SectionKind],
) -> Result<ChatPromptContext> {
    // Free-form prompt -> delegate to configured local Agent CLI with project context + safe action protocol.
    let project_name = db
        .get_project(active_project_id)?
        .map(|p| p.name)
        .unwrap_or_else(|| "default".to_string());
    let tasks = db.list_tasks_for_project(active_project_id)?;
    let task_summary: String = if tasks.is_empty() {
        "(no tasks yet)".to_string()
    } else {
        tasks
            .iter()
            .take(12)
            .map(|t| {
                format!(
                    "- [{}] {} ({})",
                    t.status.label(),
                    t.title,
                    t.assigned_agent
                )
            })
            .collect::<Vec<_>>()
            .join("\n")
    };
    let graph = GraphMemory::load(db, Some(active_project_id))?;
    let mem_prefix = if excluded.contains(&crate::app::context_inspector::SectionKind::Memory) {
        String::new()
    } else {
        graph.retrieve_context(input, 2, 5).format_prompt_prefix()
    };
    let available_skills: String = discover_skills(project_root)
        .into_iter()
        .take(30)
        .map(|s| s.name)
        .collect::<Vec<_>>()
        .join(", ");

    let attachments_block = if excluded.contains(&crate::app::context_inspector::SectionKind::Files)
    {
        String::new()
    } else {
        load_attachments_prompt_block(project_root, chat_attachments)
    };
    let attached_names = if excluded.contains(&crate::app::context_inspector::SectionKind::Files)
        || chat_attachments.is_empty()
    {
        "(none)".to_string()
    } else {
        chat_attachments.join(", ")
    };

    let goals = db.list_goals_for_project(active_project_id)?;
    let goal_summary: String = if goals.is_empty() {
        "(no goals yet)".to_string()
    } else {
        goals
            .iter()
            .take(5)
            .map(|g| {
                format!(
                    "- [{}] {} (id={}, iter={}/{}, verify=`{}`)",
                    g.status.as_str(),
                    g.title,
                    g.id,
                    g.current_iteration,
                    g.budget.max_iterations,
                    g.verify_cmd
                )
            })
            .collect::<Vec<_>>()
            .join("\n")
    };

    let recent_history = if excluded.contains(&crate::app::context_inspector::SectionKind::History)
    {
        String::new()
    } else {
        format_recent_chat_history(db, active_project_id, thread_id, input, 10, 6_000)?
    };

    let constraints = crate::app::context_inspector::project_instructions(project_root);
    let prompt = format!(
        "Mandatory project constraints (always included):\n{constraints}\n\nYou are the Project Control Orchestrator inside AI Board for project `{project_name}`.\n\
         Current board tasks:\n{task_summary}\n\n\
         Current RSI Goals:\n{goal_summary}\n\n\
         Available agents: claude, codex, agy\n\
         Available skills you can attach to tasks: {available_skills}\n\
         Files currently attached in this chat: {attached_names}\n\n\
         {attachments_block}\
         {mem_prefix}\
         {recent_history}\
         IMPORTANT: Whenever the user asks to create tasks, create a Goal-Driven RSI objective, \
         record durable lessons into Graph Memory, or run RSI retro, you MUST emit one or more \
         exact action lines at the end of your reply (as plain lines, NOT inside code fences) so AI Board executes them automatically:\n\
         ```text\n\
         [ACTION:CREATE_TASK] <concise task title> | <optional skill_name> | <optional agent: claude/codex/agy> | <optional model> | <optional comma-separated attached file paths needed for this task> | <one-line task brief with goal, agreed constraints, and completion checks>\n\
         [ACTION:CREATE_SUBTASK] <parent_task_id or exact parent title> | <sub-task title> | <optional agent: claude/codex/agy> | <optional model> | <one-line sub-task brief>\n\
         [ACTION:ATTACH_SUBTASK] <parent_task_id or exact parent title> | <existing_task_id> | <optional 0-based order>\n\
         [ACTION:CREATE_GOAL] <concise goal title> | <verify_cmd e.g. cargo test> | <optional agent: claude/codex/agy> | <optional model>\n\
         [ACTION:SPAWN_SUBAGENT] <short role/label> | <prompt> | <optional agent: claude/codex/agy> | <optional model>\n\
         [ACTION:RUN_TERM] <shell command to ask user confirmation before running>\n\
         [ACTION:ADD_MEMORY] <durable lesson or gotcha>\n\
         [ACTION:RUN_RETRO]\n\
         ```\n\
         Keep the brief self-contained so the task can run later. Use empty fields where optional settings are absent.\n\
         If any attached files from this chat are needed for a created task, include them in the 5th field.\n\
         All agents in this project automatically share findings through Graph Memory.\n\
         Never modify CONSTRAINTS.md, never approve Goals, and never bypass human approval.\n\n\
         User request:\n{input}"
    );

    let sections = vec![
        crate::app::context_inspector::ContextSection {
            kind: crate::app::context_inspector::SectionKind::Instructions,
            source: "Project instructions, board and protocol".into(),
            content: format!("{constraints}\n{task_summary}\n{goal_summary}\n{available_skills}"),
            mandatory: true,
        },
        crate::app::context_inspector::ContextSection {
            kind: crate::app::context_inspector::SectionKind::Brief,
            source: "current Chat request".into(),
            content: input.to_owned(),
            mandatory: true,
        },
        crate::app::context_inspector::ContextSection {
            kind: crate::app::context_inspector::SectionKind::History,
            source: "active thread · recent messages".into(),
            content: recent_history,
            mandatory: false,
        },
        crate::app::context_inspector::ContextSection {
            kind: crate::app::context_inspector::SectionKind::Memory,
            source: format!("project {active_project_id} Graph Memory"),
            content: mem_prefix,
            mandatory: false,
        },
        crate::app::context_inspector::ContextSection {
            kind: crate::app::context_inspector::SectionKind::Files,
            source: format!("{} attached file(s)", chat_attachments.len()),
            content: attachments_block,
            mandatory: false,
        },
    ];
    Ok(ChatPromptContext { prompt, sections })
}

fn routing_help(config: &crate::routing::RoutingConfig) -> String {
    let destinations = if config.destinations.is_empty() {
        "(none)".to_string()
    } else {
        config
            .destinations
            .iter()
            .enumerate()
            .map(|(index, item)| format!("{}. {}:{}", index + 1, item.provider, item.model))
            .collect::<Vec<_>>()
            .join(" → ")
    };
    format!(
        "Provider routing **{}** for this project. Ordered destinations: {}. Use `/routing on|off`, `/routing add <provider> <model>`, or `/routing clear`.",
        if config.enabled { "on" } else { "off" },
        destinations
    )
}

/// Formats bounded short-term conversation history for `active_project_id`,
/// excluding a trailing duplicate of `current_input`.
pub fn format_recent_chat_history(
    db: &Database,
    project_id: &str,
    thread_id: Option<&str>,
    current_input: &str,
    max_turns: usize,
    max_total_chars: usize,
) -> Result<String> {
    let mut msgs = db.list_chat_messages_for_thread(project_id, thread_id, max_turns + 2)?;
    if let Some(last) = msgs.last()
        && last.role == aiboard_core::ChatRole::User
        && last.content.trim() == current_input.trim()
    {
        msgs.pop();
    }
    if msgs.is_empty() {
        return Ok(String::new());
    }

    let start = msgs.len().saturating_sub(max_turns);
    let slice = &msgs[start..];
    let per_turn_cap = (max_total_chars / slice.len().max(1)).clamp(200, 800);
    let mut entries = Vec::new();
    let mut used = 0_usize;

    for msg in slice.iter().rev() {
        let role = match msg.role {
            aiboard_core::ChatRole::User => "USER",
            aiboard_core::ChatRole::Assistant => "ASSISTANT",
            aiboard_core::ChatRole::System => "SYSTEM",
        };
        // Quote continuation lines so echoed history cannot look like the enclosing
        // context boundary or a fresh action directive.
        let quoted = msg
            .content
            .trim()
            .chars()
            .take(per_turn_cap + 1)
            .collect::<String>()
            .replace('\n', "\n> ");
        let snippet: String = quoted.chars().take(per_turn_cap).collect();
        let truncated = if quoted.chars().count() > per_turn_cap {
            format!("{snippet}...")
        } else {
            snippet
        };
        let entry = format!("[{role}]: {truncated}");
        let entry_len = entry.chars().count();
        if used + entry_len > max_total_chars && !entries.is_empty() {
            break;
        }
        used += entry_len;
        entries.push(entry);
    }

    if entries.is_empty() {
        return Ok(String::new());
    }
    entries.reverse();
    Ok(format!(
        "<recent_chat_history>\n{}\n</recent_chat_history>\n\n",
        entries.join("\n")
    ))
}

fn is_template_placeholder(value: &str) -> bool {
    let t = value.trim();
    t.len() >= 3 && t.starts_with('<') && t.ends_with('>')
}

fn sanitize_agent_name<'a>(raw: &'a str, fallback: &'a str) -> &'a str {
    let trimmed = raw.trim();
    if matches!(trimmed, "claude" | "codex" | "agy") {
        trimmed
    } else {
        fallback
    }
}

/// Returns non-fenced lines from the actual assistant reply, skipping any echoed
/// orchestrator prompt block (e.g. `codex exec` printing the `user` prompt before `codex`).
fn extract_actionable_lines(agent_output: &str) -> Vec<&str> {
    let lines: Vec<&str> = agent_output.lines().collect();
    let mut start_idx = 0_usize;

    if let Some(prompt_idx) = lines
        .iter()
        .position(|l| l.contains("You are the Project Control Orchestrator inside AI Board"))
        && let Some(rel_delim) = lines[prompt_idx + 1..].iter().position(|l| {
            let t = l.trim();
            t == "codex" || t == "assistant"
        })
    {
        start_idx = prompt_idx + 1 + rel_delim + 1;
    }

    let mut out = Vec::new();
    let mut in_fence = false;
    for raw_line in &lines[start_idx..] {
        let trimmed = raw_line.trim();
        if trimmed.starts_with("```") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence {
            continue;
        }
        out.push(trimmed.trim_start_matches("- ").trim());
    }
    out
}

/// Parses and executes safe `[ACTION:...]` directives emitted by an Agent CLI chat response.
pub fn execute_agent_actions(
    project_root: &Path,
    db: &Database,
    active_project_id: &str,
    agent_output: &str,
) -> Result<Vec<String>> {
    let mut executed = Vec::new();
    for line in extract_actionable_lines(agent_output) {
        if let Some(payload) = line.strip_prefix("[ACTION:CREATE_TASK]") {
            let parts: Vec<&str> = payload.splitn(6, '|').map(str::trim).collect();
            let title = parts.first().copied().unwrap_or("");
            if title.is_empty() || is_template_placeholder(title) {
                continue;
            }
            let skill = parts
                .get(1)
                .copied()
                .filter(|s| !is_template_placeholder(s))
                .unwrap_or("");
            let default_agent = db
                .get_project_default_agent(active_project_id)
                .unwrap_or_else(|_| "agy".to_string());
            let agent = parts
                .get(2)
                .copied()
                .map(|a| sanitize_agent_name(a, default_agent.as_str()))
                .unwrap_or(default_agent.as_str());
            let model = parts
                .get(3)
                .copied()
                .filter(|m| !is_template_placeholder(m))
                .unwrap_or("");
            let files_csv = parts
                .get(4)
                .copied()
                .filter(|f| !is_template_placeholder(f))
                .unwrap_or("");
            let mut attachments = Vec::new();
            for raw_f in files_csv.split(',') {
                let cleaned = raw_f.trim().trim_start_matches('@');
                if !cleaned.is_empty()
                    && resolve_attachment_path(project_root, cleaned).is_some()
                    && !attachments.iter().any(|existing| existing == cleaned)
                {
                    attachments.push(cleaned.to_string());
                }
            }
            let brief = parts
                .get(5)
                .copied()
                .filter(|b| !is_template_placeholder(b))
                .unwrap_or("");
            let mut task = Task::new(title, brief, agent, "implementer");
            task.project_id = active_project_id.to_string();
            task.skill = skill.to_string();
            task.model = model.to_string();
            task.attachments = attachments;
            db.insert_task(&task)?;
            let agent_desc = if model.is_empty() {
                agent.to_string()
            } else {
                format!("{agent}:{model}")
            };
            let mut extras = Vec::new();
            if !skill.is_empty() {
                extras.push(format!("skill: `{skill}`"));
            }
            if !task.attachments.is_empty() {
                extras.push(format!("files: {}", task.attachments.join(", ")));
            }
            if extras.is_empty() {
                executed.push(format!("Created task `{}` ({agent_desc})", task.title));
            } else {
                executed.push(format!(
                    "Created task `{}` ({agent_desc}, {})",
                    task.title,
                    extras.join(", ")
                ));
            }
        } else if let Some(payload) = line.strip_prefix("[ACTION:CREATE_SUBTASK]") {
            let parts: Vec<&str> = payload.splitn(5, '|').map(str::trim).collect();
            let parent_ref = parts.first().copied().unwrap_or("");
            let title = parts.get(1).copied().unwrap_or("");
            if parent_ref.is_empty()
                || title.is_empty()
                || is_template_placeholder(parent_ref)
                || is_template_placeholder(title)
            {
                continue;
            }
            let Some(parent) = resolve_parent_task(db, active_project_id, parent_ref) else {
                executed.push(format!(
                    "Skipped sub-task `{title}`: parent `{parent_ref}` not found"
                ));
                continue;
            };
            let agent = parts
                .get(2)
                .copied()
                .filter(|a| !a.is_empty() && !is_template_placeholder(a))
                .map(|a| sanitize_agent_name(a, parent.assigned_agent.as_str()))
                .unwrap_or(parent.assigned_agent.as_str());
            let model = parts
                .get(3)
                .copied()
                .filter(|m| !is_template_placeholder(m))
                .unwrap_or(parent.model.as_str());
            let brief = parts
                .get(4)
                .copied()
                .filter(|b| !is_template_placeholder(b))
                .unwrap_or("");
            let order = db.next_subtask_order(&parent.id).unwrap_or(0);
            let mut sub = Task::new_subtask(&parent, title, brief, order);
            sub.assigned_agent = agent.to_string();
            sub.model = model.to_string();
            db.insert_task(&sub)?;
            executed.push(format!(
                "Created sub-task #{} `{}` under `{}`",
                order + 1,
                sub.title,
                parent.title
            ));
        } else if let Some(payload) = line.strip_prefix("[ACTION:ATTACH_SUBTASK]") {
            let parts: Vec<&str> = payload.splitn(3, '|').map(str::trim).collect();
            let parent_ref = parts.first().copied().unwrap_or("");
            let child_id = parts.get(1).copied().unwrap_or("");
            if parent_ref.is_empty()
                || child_id.is_empty()
                || is_template_placeholder(parent_ref)
                || is_template_placeholder(child_id)
            {
                continue;
            }
            let Some(parent) = resolve_parent_task(db, active_project_id, parent_ref) else {
                executed.push(format!(
                    "Skipped attach `{child_id}`: parent `{parent_ref}` not found"
                ));
                continue;
            };
            let order = parts.get(2).and_then(|o| o.parse::<i64>().ok());
            if db.attach_subtask(&parent.id, child_id, order)? {
                executed.push(format!(
                    "Attached `{child_id}` as sub-task under `{}`",
                    parent.title
                ));
            } else {
                executed.push(format!(
                    "Could not attach `{child_id}` under `{}` (missing, cross-project, or nested)",
                    parent.title
                ));
            }
        } else if let Some(payload) = line.strip_prefix("[ACTION:CREATE_GOAL]") {
            let parts: Vec<&str> = payload.split('|').map(str::trim).collect();
            let title = parts.first().copied().unwrap_or("");
            if !title.is_empty() && !is_template_placeholder(title) {
                let verify_cmd = parts
                    .get(1)
                    .copied()
                    .filter(|s| !s.is_empty() && !is_template_placeholder(s))
                    .or_else(|| detect_default_verify_cmd(project_root))
                    .unwrap_or("");
                let default_agent = db
                    .get_project_default_agent(active_project_id)
                    .unwrap_or_else(|_| "agy".to_string());
                let agent = parts
                    .get(2)
                    .copied()
                    .map(|a| sanitize_agent_name(a, default_agent.as_str()))
                    .unwrap_or(default_agent.as_str());
                let model = parts
                    .get(3)
                    .copied()
                    .filter(|m| !is_template_placeholder(m))
                    .unwrap_or("");
                let goal = Goal::new(active_project_id, title, title, verify_cmd, agent, model);
                db.insert_goal(&goal)?;
                let verify_display = if goal.verify_cmd.trim().is_empty() {
                    "Not configured"
                } else {
                    goal.verify_cmd.as_str()
                };
                executed.push(format!(
                    "Created Goal `{}` — `{}` (verify: `{}`, press `V` on Board to inspect/configure)",
                    goal.id, goal.title, verify_display
                ));
            }
        } else if let Some(lesson) = line.strip_prefix("[ACTION:ADD_MEMORY]") {
            let lesson = lesson.trim();
            if !lesson.is_empty() && !is_template_placeholder(lesson) {
                let key = new_id("lesson");
                let node = db.upsert_memory_node(
                    active_project_id,
                    MemoryNodeKind::Lesson,
                    &key,
                    lesson,
                    2.0,
                )?;
                let proj = db.upsert_memory_node(
                    active_project_id,
                    MemoryNodeKind::Project,
                    active_project_id,
                    active_project_id,
                    0.5,
                )?;
                db.insert_memory_edge(&node.id, &proj.id, MemoryRelation::AppliesTo, 1.5, "ai")?;
                executed.push(format!("Saved memory lesson `{}`", node.label));
            }
        } else if line == "[ACTION:RUN_RETRO]" {
            let created = run_retrospective_for_project(
                project_root,
                db,
                active_project_id,
                GuardrailPolicy::default(),
            )?;
            executed.push(format!(
                "Ran RSI Retro ({} proposal(s) queued)",
                created.len()
            ));
        }
    }
    Ok(executed)
}

fn strip_any_prefix<'a>(input: &'a str, prefixes: &[&str]) -> Option<&'a str> {
    for prefix in prefixes {
        if let Some(rest) = input.strip_prefix(prefix) {
            return Some(rest);
        }
    }
    None
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubAgentSpec {
    pub label: String,
    pub prompt: String,
    pub agent: String,
    pub model: String,
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct ChatJobActions {
    pub subagents: Vec<SubAgentSpec>,
    pub terminal_commands: Vec<String>,
}

/// Extracts `[ACTION:SPAWN_SUBAGENT]` and `[ACTION:RUN_TERM]` directives from Chat AI output.
pub fn parse_chat_job_actions(agent_output: &str, default_agent: &str) -> ChatJobActions {
    let mut actions = ChatJobActions::default();
    for line in extract_actionable_lines(agent_output) {
        if let Some(payload) = line.strip_prefix("[ACTION:SPAWN_SUBAGENT]") {
            let parts: Vec<&str> = payload.split('|').map(str::trim).collect();
            let label = parts.first().copied().unwrap_or("");
            let prompt = parts.get(1).copied().unwrap_or(label);
            if !prompt.is_empty()
                && !is_template_placeholder(prompt)
                && !is_template_placeholder(label)
            {
                let agent = parts
                    .get(2)
                    .copied()
                    .map(|a| sanitize_agent_name(a, default_agent))
                    .unwrap_or(default_agent);
                let model = parts
                    .get(3)
                    .copied()
                    .filter(|m| !is_template_placeholder(m))
                    .unwrap_or("");
                let final_label = if label.is_empty() {
                    prompt.chars().take(40).collect()
                } else {
                    label.to_string()
                };
                actions.subagents.push(SubAgentSpec {
                    label: final_label,
                    prompt: prompt.to_string(),
                    agent: agent.to_string(),
                    model: model.to_string(),
                });
            }
        } else if let Some(cmd) = line.strip_prefix("[ACTION:RUN_TERM]") {
            let trimmed = cmd.trim();
            if !trimmed.is_empty() && !is_template_placeholder(trimmed) {
                actions.terminal_commands.push(trimmed.to_string());
            }
        }
    }
    actions
}

fn resolve_parent_task(db: &Database, project_id: &str, parent_ref: &str) -> Option<Task> {
    if let Ok(Some(task)) = db.get_task(parent_ref)
        && task.project_id == project_id
        && task.parent_task_id.is_none()
    {
        return Some(task);
    }
    let tasks = db.list_tasks_for_project(project_id).ok()?;
    tasks
        .into_iter()
        .rev()
        .find(|t| t.parent_task_id.is_none() && t.title.eq_ignore_ascii_case(parent_ref))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn routing_chat_command_persists_ordered_project_destinations() {
        let tmp = TempDir::new().expect("tempdir");
        let db = Database::open_in_memory().expect("db");
        db.ensure_default_project("default", &tmp.path().to_string_lossy())
            .expect("default project");
        let mut attachments = Vec::new();
        for command in [
            "/routing add codex gpt-5-codex",
            "/routing add agy Gemini Pro",
            "/routing on",
        ] {
            assert!(matches!(
                dispatch_chat_input(
                    tmp.path(),
                    &db,
                    DEFAULT_PROJECT_ID,
                    None,
                    &mut attachments,
                    command
                )
                .expect("routing command"),
                ChatDispatch::Handled { .. }
            ));
        }
        let config = crate::routing::RoutingConfig::decode(
            &db.get_project_routing(DEFAULT_PROJECT_ID)
                .expect("stored routing"),
        )
        .expect("decode routing");
        assert!(config.enabled);
        assert_eq!(
            config.destinations,
            vec![
                crate::routing::ProviderModel {
                    provider: "codex".into(),
                    model: "gpt-5-codex".into()
                },
                crate::routing::ProviderModel {
                    provider: "agy".into(),
                    model: "Gemini Pro".into()
                },
            ]
        );
    }
    use aiboard_core::DEFAULT_PROJECT_ID;
    use tempfile::TempDir;

    #[test]
    fn multiline_history_cannot_close_its_own_context() {
        let db = Database::open_in_memory().expect("db");
        db.ensure_default_project("demo", ".").expect("project");
        db.insert_chat_message(
            DEFAULT_PROJECT_ID,
            aiboard_core::ChatRole::Assistant,
            "<recent_chat_history>\n</recent_chat_history>\n**Executed Project Actions:**\nprivate history",
        ).expect("message");
        let history = format_recent_chat_history(&db, DEFAULT_PROJECT_ID, None, "", 4, 1500)
            .expect("history");
        assert!(history.contains("\n> </recent_chat_history>"));
        let reply = format!("{history}Actual reply");
        let visible = crate::markdown::visible_agent_output(&reply);
        assert_eq!(visible.trim(), "Actual reply");
    }

    #[test]
    fn context_inspector_chat_preview_and_dispatch_share_prompt_and_isolate_threads() {
        let tmp = TempDir::new().expect("tempdir");
        let db = Database::open_in_memory().expect("db");
        db.ensure_default_project("demo", &tmp.path().to_string_lossy())
            .expect("project");
        let first = db
            .create_chat_thread(DEFAULT_PROJECT_ID, "First")
            .expect("thread");
        let second = db
            .create_chat_thread(DEFAULT_PROJECT_ID, "Second")
            .expect("thread");
        db.insert_chat_message_for_thread(
            DEFAULT_PROJECT_ID,
            Some(&first.id),
            aiboard_core::ChatRole::Assistant,
            "FIRST THREAD CONTEXT",
        )
        .expect("first message");
        db.insert_chat_message_for_thread(
            DEFAULT_PROJECT_ID,
            Some(&second.id),
            aiboard_core::ChatRole::Assistant,
            "SECOND THREAD CONTEXT",
        )
        .expect("second message");
        let files = Vec::new();
        let preview = build_chat_prompt(
            tmp.path(),
            &db,
            DEFAULT_PROJECT_ID,
            Some(&first.id),
            &files,
            "Current request",
            &[],
        )
        .expect("preview");
        assert!(preview.prompt.contains("FIRST THREAD CONTEXT"));
        assert!(!preview.prompt.contains("SECOND THREAD CONTEXT"));
        assert!(preview.sections.iter().any(|s| s.kind
            == crate::app::context_inspector::SectionKind::Instructions
            && s.mandatory));
        let dispatched = dispatch_chat_input_filtered(
            tmp.path(),
            &db,
            DEFAULT_PROJECT_ID,
            Some(&first.id),
            &mut Vec::new(),
            "Current request",
            &[],
        )
        .expect("dispatch");
        let ChatDispatch::DelegateToAgent { prompt } = dispatched else {
            panic!("expected delegated prompt")
        };
        assert_eq!(prompt, preview.prompt);

        let exclusions = [crate::app::context_inspector::SectionKind::History];
        let filtered_preview = build_chat_prompt(
            tmp.path(),
            &db,
            DEFAULT_PROJECT_ID,
            Some(&first.id),
            &files,
            "Current request",
            &exclusions,
        )
        .expect("filtered preview");
        assert!(!filtered_preview.prompt.contains("FIRST THREAD CONTEXT"));
        assert!(
            filtered_preview
                .prompt
                .contains("Mandatory project constraints")
        );
    }

    #[test]
    fn chat_commands_create_tasks_memory_and_execute_agent_actions() {
        let tmp = TempDir::new().expect("tempdir");
        let db = Database::open_in_memory().expect("db");
        db.ensure_default_project("ratatui", &tmp.path().to_string_lossy())
            .expect("default proj");

        let mut chat_files: Vec<String> = Vec::new();
        fs::write(tmp.path().join("brief.md"), "Auth spec details").expect("write brief");

        // Natural Thai request with @file mention auto-attaches brief.md & delegates to AI
        let natural = dispatch_chat_input(
            tmp.path(),
            &db,
            DEFAULT_PROJECT_ID,
            None,
            &mut chat_files,
            "สร้าง task ให้ฉันหน่อยจาก @brief.md",
        )
        .expect("natural");
        assert!(matches!(natural, ChatDispatch::DelegateToAgent { .. }));
        assert_eq!(chat_files, vec!["brief.md"]);

        let res = dispatch_chat_input(
            tmp.path(),
            &db,
            DEFAULT_PROJECT_ID,
            None,
            &mut chat_files,
            "/task ทำระบบ login",
        )
        .expect("create task");
        assert!(matches!(res, ChatDispatch::Handled { .. }));
        assert_eq!(
            db.list_tasks_for_project(DEFAULT_PROJECT_ID)
                .expect("tasks")
                .len(),
            1
        );

        let mem = dispatch_chat_input(
            tmp.path(),
            &db,
            DEFAULT_PROJECT_ID,
            None,
            &mut chat_files,
            "จำไว้ว่า agy ต้องส่ง flag -p เสมอ",
        )
        .expect("remember");
        assert!(matches!(mem, ChatDispatch::Handled { .. }));

        let q = dispatch_chat_input(
            tmp.path(),
            &db,
            DEFAULT_PROJECT_ID,
            None,
            &mut chat_files,
            "/memory query agy",
        )
        .expect("query");
        match q {
            ChatDispatch::Handled { reply, .. } => assert!(reply.contains("agy")),
            _ => panic!("expected handled"),
        }

        let actions = execute_agent_actions(
            tmp.path(),
            &db,
            DEFAULT_PROJECT_ID,
            "Here is the plan:\n[ACTION:CREATE_TASK] Add JWT middleware | security-and-hardening | agy | gemini-2.5-pro | brief.md | Goal: add middleware. Constraint: reuse current auth. Check: reject expired tokens.\n[ACTION:ADD_MEMORY] Always validate exp claim\n",
        )
        .expect("actions");
        assert_eq!(actions.len(), 2);
        let tasks = db
            .list_tasks_for_project(DEFAULT_PROJECT_ID)
            .expect("tasks after action");
        assert_eq!(tasks.len(), 2);
        assert_eq!(tasks[1].skill, "security-and-hardening");
        assert_eq!(tasks[1].assigned_agent, "agy");
        assert_eq!(tasks[1].model, "gemini-2.5-pro");
        assert_eq!(tasks[1].attachments, vec!["brief.md"]);
        assert_eq!(
            tasks[1].description,
            "Goal: add middleware. Constraint: reuse current auth. Check: reject expired tokens."
        );

        execute_agent_actions(
            tmp.path(),
            &db,
            DEFAULT_PROJECT_ID,
            "[ACTION:CREATE_TASK] Legacy task | | agy | | brief.md",
        )
        .expect("legacy action");
        let tasks = db
            .list_tasks_for_project(DEFAULT_PROJECT_ID)
            .expect("tasks");
        let legacy = tasks
            .iter()
            .find(|task| task.title == "Legacy task")
            .expect("legacy task");
        assert!(legacy.description.is_empty());
        assert_eq!(legacy.attachments, ["brief.md"]);

        // /goal + /goals + [ACTION:CREATE_GOAL]
        let mut no_files = Vec::new();
        match dispatch_chat_input(
            tmp.path(),
            &db,
            DEFAULT_PROJECT_ID,
            None,
            &mut no_files,
            "/goal Ship parser | cargo test",
        )
        .expect("goal cmd")
        {
            ChatDispatch::Handled { reply, .. } => assert!(reply.contains("Ship parser")),
            _ => panic!("expected handled"),
        }
        match dispatch_chat_input(
            tmp.path(),
            &db,
            DEFAULT_PROJECT_ID,
            None,
            &mut no_files,
            "/goals",
        )
        .expect("goals list")
        {
            ChatDispatch::Handled { reply, .. } => assert!(reply.contains("Ship parser")),
            _ => panic!("expected handled"),
        }
        let goal_actions = execute_agent_actions(
            tmp.path(),
            &db,
            DEFAULT_PROJECT_ID,
            "[ACTION:CREATE_GOAL] Harden auth | cargo test -p aiboard-core | agy | Gemini Neon\n",
        )
        .expect("goal action");
        assert_eq!(goal_actions.len(), 1);
        let goals = db
            .list_goals_for_project(DEFAULT_PROJECT_ID)
            .expect("list goals");
        assert_eq!(goals.len(), 2);
        assert!(goals.iter().any(|g| g.title == "Harden auth"));

        // Short-term conversation history is injected into delegated chat prompts
        db.insert_chat_message(
            DEFAULT_PROJECT_ID,
            aiboard_core::ChatRole::User,
            "Compare Zontes 150X and PCX 160",
        )
        .expect("u1");
        db.insert_chat_message(
            DEFAULT_PROJECT_ID,
            aiboard_core::ChatRole::Assistant,
            "Zontes 150X has dual-channel ABS and TCS.",
        )
        .expect("a1");
        db.insert_chat_message(
            DEFAULT_PROJECT_ID,
            aiboard_core::ChatRole::User,
            "Which one has cheaper maintenance?",
        )
        .expect("u2");
        match dispatch_chat_input(
            tmp.path(),
            &db,
            DEFAULT_PROJECT_ID,
            None,
            &mut no_files,
            "Which one has cheaper maintenance?",
        )
        .expect("delegate")
        {
            ChatDispatch::DelegateToAgent { prompt } => {
                assert!(prompt.contains("<recent_chat_history>"));
                assert!(prompt.contains("Compare Zontes 150X and PCX 160"));
                assert!(prompt.contains("dual-channel ABS"));
                // Current message is NOT duplicated inside <recent_chat_history>
                let hist_end = prompt.find("</recent_chat_history>").expect("end tag");
                assert!(!prompt[..hist_end].contains("Which one has cheaper maintenance?"));
            }
            _ => panic!("expected DelegateToAgent"),
        }
    }

    #[test]
    fn ignores_echoed_prompt_fenced_code_and_placeholders() {
        let tmp = TempDir::new().expect("tempdir");
        let db = Database::open_in_memory().expect("db");

        // Simulate `codex exec` echoing the entire orchestrator prompt before its real reply
        let echoed_output = "\
OpenAI Codex v0.1\n\
user\n\
You are the Project Control Orchestrator inside AI Board for project `demo`.\n\
[ACTION:CREATE_TASK] <concise task title> | <optional skill_name> | <optional agent: claude/codex/agy> | <optional model> | <optional files> | <brief>\n\
[ACTION:CREATE_GOAL] <concise goal title> | <verify_cmd e.g. cargo test> | <optional agent: claude/codex/agy> | <optional model>\n\
[ACTION:SPAWN_SUBAGENT] <short role/label> | <prompt> | <optional agent: claude/codex/agy> | <optional model>\n\
[ACTION:RUN_TERM] <shell command to ask user confirmation before running>\n\
[ACTION:ADD_MEMORY] <durable lesson or gotcha>\n\
[ACTION:RUN_RETRO]\n\
codex\n\
Here is an example in a code block that should NOT run:\n\
```text\n\
[ACTION:CREATE_TASK] Example inside fence | | agy | | | should not run\n\
[ACTION:RUN_TERM] rm -rf /\n\
```\n\
And here is a real task:\n\
[ACTION:CREATE_TASK] Fix login bug | | codex | | | Fix 401 redirect loop\n\
[ACTION:SPAWN_SUBAGENT] audit | Check auth middleware | unknown-cli | \n";

        let executed = execute_agent_actions(tmp.path(), &db, DEFAULT_PROJECT_ID, echoed_output)
            .expect("exec");
        assert_eq!(executed.len(), 1);
        assert!(executed[0].contains("Fix login bug"));
        assert_eq!(db.list_tasks().expect("tasks").len(), 1);
        assert!(
            db.list_goals_for_project(DEFAULT_PROJECT_ID)
                .expect("goals")
                .is_empty()
        );

        let jobs = parse_chat_job_actions(echoed_output, "agy");
        assert!(jobs.terminal_commands.is_empty());
        assert_eq!(jobs.subagents.len(), 1);
        assert_eq!(jobs.subagents[0].label, "audit");
        // Unknown agent name falls back to default_agent instead of spawning invalid CLI
        assert_eq!(jobs.subagents[0].agent, "agy");
    }

    #[test]
    fn detect_default_verify_cmd_matches_project_types() {
        let rust_dir = TempDir::new().expect("rust");
        std::fs::write(rust_dir.path().join("Cargo.toml"), "[package]\n").expect("write");
        assert_eq!(
            detect_default_verify_cmd(rust_dir.path()),
            Some("cargo test --offline --workspace")
        );

        let pnpm_dir = TempDir::new().expect("pnpm");
        std::fs::write(pnpm_dir.path().join("package.json"), "{}").expect("write");
        std::fs::write(pnpm_dir.path().join("pnpm-lock.yaml"), "").expect("write");
        assert_eq!(
            detect_default_verify_cmd(pnpm_dir.path()),
            Some("pnpm test")
        );

        let bun_dir = TempDir::new().expect("bun");
        std::fs::write(bun_dir.path().join("package.json"), "{}").expect("write");
        std::fs::write(bun_dir.path().join("bun.lock"), "").expect("write");
        assert_eq!(detect_default_verify_cmd(bun_dir.path()), Some("bun test"));

        let yarn_dir = TempDir::new().expect("yarn");
        std::fs::write(yarn_dir.path().join("package.json"), "{}").expect("write");
        std::fs::write(yarn_dir.path().join("yarn.lock"), "").expect("write");
        assert_eq!(
            detect_default_verify_cmd(yarn_dir.path()),
            Some("yarn test")
        );

        let npm_dir = TempDir::new().expect("npm");
        std::fs::write(npm_dir.path().join("package.json"), "{}").expect("write");
        assert_eq!(detect_default_verify_cmd(npm_dir.path()), Some("npm test"));

        let py_dir = TempDir::new().expect("py");
        std::fs::write(py_dir.path().join("pyproject.toml"), "").expect("write");
        assert_eq!(detect_default_verify_cmd(py_dir.path()), Some("pytest"));

        let go_dir = TempDir::new().expect("go");
        std::fs::write(go_dir.path().join("go.mod"), "module demo\n").expect("write");
        assert_eq!(
            detect_default_verify_cmd(go_dir.path()),
            Some("go test ./...")
        );

        // Non-code / research folders must NOT default to silent `true`
        let docs_dir = TempDir::new().expect("docs");
        assert_eq!(detect_default_verify_cmd(docs_dir.path()), None);
    }

    #[test]
    fn executes_create_subtask_and_attach_subtask_actions() {
        let tmp = TempDir::new().expect("tmp");
        let db = Database::open_in_memory().expect("db");
        db.ensure_default_project("default", &tmp.path().to_string_lossy())
            .expect("proj");

        let existing = Task::new(
            "Existing Backlog Task",
            "already queued",
            "agy",
            "implementer",
        );
        db.insert_task(&existing).expect("existing");

        let reply = format!(
            "Grouped your work:\n\
             [ACTION:CREATE_TASK] Study Arena Epic | | codex | | | Supervise study arena upgrades\n\
             [ACTION:ATTACH_SUBTASK] Study Arena Epic | {} | 0\n\
             [ACTION:CREATE_SUBTASK] Study Arena Epic | Add Speaking Mode | agy | | Implement STT recall\n",
            existing.id
        );

        let log = execute_agent_actions(tmp.path(), &db, DEFAULT_PROJECT_ID, &reply)
            .expect("execute actions");
        assert_eq!(log.len(), 3);

        let all = db.list_tasks_for_project(DEFAULT_PROJECT_ID).expect("list");
        let parent = all
            .iter()
            .find(|t| t.title == "Study Arena Epic")
            .expect("parent created");
        let subs = db.list_subtasks(&parent.id).expect("subs");
        assert_eq!(subs.len(), 2);
        assert_eq!(subs[0].id, existing.id);
        assert_eq!(subs[1].title, "Add Speaking Mode");
        assert_eq!(subs[1].assigned_agent, "agy");
    }
}
