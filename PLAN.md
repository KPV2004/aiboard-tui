# Plan — Goal-Driven RSI Mode (ADR-001)

Spec: `SPEC.md` (status: proposed)

| Slice | ACs | Scope | Target Crates | Risk | Verification Command | Done |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| S1 | AC1, AC2, AC3, AC10 | Core Goal/Guardrail contracts, additive SQLite schema + CAS/lease fencing, and 4 audited bug fixes | `aiboard-core`, `aiboard-db`, `aiboard-rsi`, `aiboard-tui` | high | `cargo fmt --all -- --check && cargo clippy --offline --workspace --all-targets -- -D warnings && cargo test --offline --workspace` | [x] |
| S2 | AC4, AC5, AC6, AC10 | Hardened `SubprocessRunner`, `VerificationRunner` + Phase 5a integrity gate, VaG `MemoryAdmissionGate`, bounded `eval.rs` + symlink guard | `aiboard-runner`, `aiboard-memory`, `aiboard-rsi` | high | `cargo fmt --all -- --check && cargo clippy --offline --workspace --all-targets -- -D warnings && cargo test --offline --workspace` | [x] |
| S3 | AC7, AC8, AC10 | Single-verification `GoalLoopEngine`, promotion hardening (`AIBOARD_WORKER_SUBPROCESS=1` + golden hash), and `aiboard goal` CLI | `aiboard-rsi`, `aiboard-tui` | high | `cargo fmt --all -- --check && cargo clippy --offline --workspace --all-targets -- -D warnings && cargo test --offline --workspace` | [x] |
| S4 | AC9, AC10 | Non-blocking TUI `GoalLoopEvent` channel, Goal banner + pinned human decision modals, and background Shadow A/B Eval | `aiboard-tui` | medium | `cargo fmt --all -- --check && cargo clippy --offline --workspace --all-targets -- -D warnings && cargo test --offline --workspace` | [x] |
| S5 | AC11, AC10 | Chat Background Job Manager (`jobs.rs`), `/term`, `/subagent`, `/jobs`, `/kill`, `[ACTION:SPAWN_SUBAGENT]`, and confirmation-gated `[ACTION:RUN_TERM]` | `aiboard-tui` | medium | `cargo fmt --all -- --check && cargo clippy --offline --workspace --all-targets -- -D warnings && cargo test --offline --workspace` | [x] |
| S6 | AC12, AC10 | Toggleable (`M`) Live Jobs Monitor panel in `5 Chat` with live output stream, selection, and kill controls | `aiboard-tui` | low | `cargo fmt --all -- --check && cargo clippy --offline --workspace --all-targets -- -D warnings && cargo test --offline --workspace` | [x] |
| S7 | Short-term context | Persist task briefs, read bounded run tails, and route clarification to its source project | `aiboard-tui` | low | `cargo test --offline -p aiboard-tui` | [x] |
| S8 | Chat composer | Multiline editing, cursor-following viewport, and focus hints | `aiboard-tui` | low | `cargo test --offline -p aiboard-tui` | [x] |
| S9 | Context visibility | Hide internal context by default and expose raw output with a shortcut | `aiboard-tui` | low | `cargo test --offline -p aiboard-tui` | [x] |
| S10 | Live run status | Show measured activity in Chat and Task Output | `aiboard-tui` | low | `cargo test --offline -p aiboard-tui` | [x] |
| S11 | Inline output and Goal approval | Show task transcript in Board and open sign-off as a compact panel | `aiboard-tui` | low | `cargo test --offline -p aiboard-tui` | [x] |
| S12 | AC13 / R1 | Task transcript attempt picker and approval scoped to latest eligible attempt | `aiboard-tui`, `aiboard-db` | medium | `cargo test --offline --workspace run_history` | [x] |
| S13 | AC14 / R2 | Attention queue with source IDs, draft retention, and pinned approvals | `aiboard-tui` | medium | `cargo test --offline -p aiboard-tui attention_queue` | [x] |
| S14 | AC15 / R3 | Additive Chat thread migration, picker, and asynchronous routing | `aiboard-db`, `aiboard-tui` | high | `cargo test --offline --workspace chat_threads` | [x] |
| S15 | Chat Threads sidebar | Move the thread picker into Chat and preserve keyboard focus and drafts | `aiboard-tui` | low | `cargo test --offline -p aiboard-tui chat_threads_sidebar` | [x] |
| S16 | Shared sidebar shortcuts | Align focus, list actions, and tab navigation in Board and Chat | `aiboard-tui` | low | `cargo test --offline -p aiboard-tui sidebar` | [x] |
| S17 | Approval and recovery | Approval parity, durable drafts and questions, older chat history | `aiboard-db`, `aiboard-tui` | high | Workspace tests | [x] |
| S18 | Command Palette | Search actions and navigate to project data | `aiboard-tui` | low | Workspace tests | [x] |
| S19 | Task Diff Review | Attempt-specific diff and revision feedback | `aiboard-db`, `aiboard-tui` | medium | Workspace tests | [x] |
| S20 | Global Activity | Cross-project questions, runs and sign-offs | `aiboard-tui` | medium | Workspace tests | [x] |
| S21 | Thread organization | Rename, pin, archive and search | `aiboard-db`, `aiboard-tui` | high | Workspace tests | [x] |
| S22 | Task dependencies and queue | Persistent queue and cycle-safe dependency checks | `aiboard-db`, `aiboard-tui` | high | Workspace tests | [x] |
| S23 | Isolated parallel runs | Bounded execution and review in Git worktrees | `aiboard-db`, `aiboard-tui` | high | Workspace tests | [x] |
| S24 | Provider limits | Compact, non-blocking 5-hour and weekly CLI quota lookup | `aiboard-tui` | low | Provider fixtures and workspace tests | [x] |
| S25 | Inline provider limits | Surface cached limits in Chat, Task and Goal | `aiboard-tui` | low | TUI rendering and workspace tests | [x] |
| S26 | AC16 R4 | Provider routing | aiboard-tui, aiboard-db | high | `cargo test --locked --offline --workspace routing` | [x] |
| S27 | AC17 R5 | Activity timeline | aiboard-tui, aiboard-runner | high | `cargo test --locked --offline --workspace timeline` | [x] |
| S28 | AC18 R6 | Context inspector | aiboard-tui | high | `cargo test --locked --offline --workspace context_inspector` | [x] |
| S29 | AC19 R7 | Notification center | aiboard-tui | high | `cargo test --locked --offline --workspace notifications` | [x] |
| S30 | AC20 R8 | Plan mode | aiboard-tui, aiboard-db, aiboard-runner | high | `cargo test --locked --offline --workspace plan_mode` | [x] |
| S31 | AC21 R9 | Multi-agent review | aiboard-tui, aiboard-db, aiboard-runner | high | `cargo test --locked --offline --workspace agent_review` | [x] |
| S32 | AC22 R10 | Project memory and wiki | aiboard-tui, aiboard-db, aiboard-memory | high | `cargo test --locked --offline --workspace wiki_proposal` | [x] |
| S33 | AC23 | Shared 2-column Diff UI (`diff_view.rs`: File List + Unified/Side-by-Side + line numbers + hunk jump) for Task Diff & Goal Diff | `aiboard-tui` | medium | `cargo test --offline -p aiboard-tui diff_view` | [x] |
| S34 | AC24 | Tab `6 Files` + lazy Project File Tree (`file_tree.rs`) with git status badges, expand/collapse, `/` filter, and `s`/`b` sidebar focus | `aiboard-tui` | medium | `cargo test --offline -p aiboard-tui file_tree` | [x] |
| S35 | AC25, AC26 | Hybrid Built-in Code Viewer/Editor (`code_editor.rs`, undo/redo, `Ctrl+S` atomic save, `d` file diff) + `E` external `$EDITOR` handoff | `aiboard-tui` | medium | `cargo fmt --all -- --check && cargo clippy --offline --workspace --all-targets -- -D warnings && cargo test --offline --workspace` | [x] |
| S36 | AC27 | Smart Verify Command Auto-Detect (`detect_default_verify_cmd`) for Board New Goal & Chat `/goal` | `aiboard-tui` | low | `cargo test --offline -p aiboard-tui detect_default_verify_cmd` | [x] |
| S37 | AC28 | Pure-Rust Syntax Highlighting + `Ctrl+F` In-File Find (`n`/`N`) + `G` Project-Wide Grep jump-to-line in `6 Files` | `aiboard-tui` | medium | `cargo test --offline -p aiboard-tui files_search` | [x] |
| S38 | AC29 | Code → Chat (`@`) and Code → New Task (`T`) handoff from `6 Files` preserving `file:line` + attachment | `aiboard-tui` | low | `cargo fmt --all -- --check && cargo clippy --offline --workspace --all-targets -- -D warnings && cargo test --offline --workspace` | [x] |
| S46 | AC37 | Phase 1a: Remove silent `true` verify fallback; `Not configured` / Manual verify mode in Board & Chat | `aiboard-core`, `aiboard-tui` | low | `cargo test --offline -p aiboard-tui detect_default_verify_cmd` | [x] |
| S47 | AC38 | Phase 1b: Additive `goal_revisions` & `goal_criteria` SQLite tables + stale invalidation + live fingerprint check on approve | `aiboard-core`, `aiboard-db`, `aiboard-rsi` | high | `cargo test --offline -p aiboard-db goal_` | [x] |
| S48 | AC39 | Phase 1c: `GoalStatus::PendingMerge`, checked Git steps, worktree preservation on commit/merge failure, shared TUI/CLI approval path | `aiboard-core`, `aiboard-db`, `aiboard-rsi`, `aiboard-tui` | high | `cargo test --offline -p aiboard-rsi approve_and_merge` | [x] |
| S49 | AC40 | Phase 2: Separate Title/Objective/Scope/OutOfScope + editable Criteria editor + Save Draft vs Start + cross-project answer routing | `aiboard-tui`, `aiboard-db` | medium | `cargo test --offline -p aiboard-tui goal_v2_authoring` | [x] |
| S50 | AC41, AC42 | Phase 4A: `GoalPreflightReport` (blocking errors vs warnings) + baseline verification test-count capture + migration & end-to-end tests | `aiboard-runner`, `aiboard-rsi`, `aiboard-tui` | medium | `cargo fmt --all -- --check && cargo clippy --offline --workspace --all-targets -- -D warnings && cargo test --offline --workspace` | [x] |

## UX redesign S39–S45 — ข้อเสนอสำหรับ PilotBoard 0.2.1

อ้างอิง f4fb7a6 · รอตรวจสเปกก่อนพัฒนา · แผนในเครื่อง

เป้าหมายคือเริ่มจาก Chat วางแผน แก้ลำดับงาน สร้างการ์ด และตรวจผลได้โดยไม่ต้องเขียน JSON จำเลข revision หรือเปิดคู่มือ งานสั้นยังสร้างจาก Board ได้ทันที

### สิ่งที่พบ

- ทดลอง TUI ผ่าน PTY ในโปรเจกต์ชั่วคราวขนาด 80×24 และ 120×40 เปิด New Task, New Goal, Verify, Memory และ Chat ได้ทั้งสองขนาด เมื่อส่ง /plan ระบบบันทึกคู่มือคำสั่งทั้งคู่ พบข้อความ “Plan controls” ตรงตัวในสตรีมจอใหญ่เท่านั้น ต้องตรวจการตัดบรรทัดของจอเล็กเพิ่ม
- plan_mode.rs ใช้ JSON สำหรับแก้แผนและเลข revision สำหรับอนุมัติ ส่วน /plan execute สร้างการ์ดใน Backlog ชื่อ Create tasks จะบอกผลลัพธ์ตรงกว่า
- app.rs สร้าง Task แบบกรอกชื่อครั้งเดียว ส่วน Goal เริ่มทำงานทันทีเมื่อยืนยันคำสั่งตรวจ และ Memory เรียกการลบหรือ Promote จากคีย์เดียวได้
- คงแท็บ 1–6 เดิม ให้ Plan อยู่กับ Chat ของแต่ละ Thread และ Goal อยู่กับ Board ใช้ Ctrl+P เป็นทางลัดค้นหาคำสั่ง

### ตัวอย่างหน้าจอที่เสนอ

```text
5 Chat / Checkout / Payment retry                         Codex · Plan
Threads             Plan · Draft 3                    [Back to chat]
  Main              1  Add retry policy               Ready
> Payment retry   > 2  Show retry status              After 1
                    3  Test failed payments           After 1, 2

                    Show retry status
                    Display the latest failure and a Retry button.
                    Wait for   [x] Add retry policy

                    [Edit step]   [Add step]   [Review 3 tasks]
↑↓ Select    Enter Open    Esc Back    ? More
```

```text
Plan · Review 3 tasks                                  Draft 3
Project   Checkout                 Thread   Payment retry
Ready     1                        Waiting  2
No agent will run yet.
[Back to edit]    [Approve plan]

Plan · Approved 3                 [Create 3 tasks in Backlog]
Plan · Created                    [Open 3 tasks on Board]
```

สามบรรทัดการทำงานด้านบนเป็นคนละสถานะ แสดงเฉพาะปุ่มที่ใช้ได้ในขั้นนั้น เลือกด้วยคีย์บอร์ดได้ทั้งหมด

### ลำดับงานและเกณฑ์จบ

**S39 · ระบบนำทางร่วม** — app.rs, ui.rs, command_palette.rs

- ให้ footer และ Help อ่านจากรายการคำสั่งเดียวกับตัวรับคีย์ แสดงปุ่มที่ใช้ได้จริงไม่เกิน 4 รายการตามหน้า โฟกัส และสถานะ กด ? ดูทั้งหมดแบบเลื่อนได้ บอกสถานะด้วยข้อความและสี เน้นกรอบที่รับคีย์
- นอกช่องพิมพ์ใช้ลูกศรหรือ j/k เลือก Enter เปิด Esc กลับหนึ่งระดับ s ย้ายโฟกัส Sidebar และ b ซ่อนหรือแสดง ในช่องพิมพ์ตัวอักษรต้องเป็นข้อความ คง Tab สลับหน้าตามเดิมเมื่ออยู่นอกฟอร์ม
- 80×24 เปิดรายละเอียดแทนพื้นที่รายการชั่วคราว 120×40 เปิดคู่กัน ปรับตามความกว้างที่เหลือหลังหัก Sidebar กล่องยืนยันสูงตามเนื้อหา แสดง provider, model และโควตา 5h/1w ใกล้ input เพียงจุดเดียว
- ผ่านเมื่อทุกหน้ามองเห็นปุ่มหลัก กด Esc คืนตำแหน่งเดิม และการพิมพ์ภาษาไทยหรือวางหลายบรรทัดไม่เรียกคำสั่งลัด

**S40 · Chat และทางเข้า Plan** — chat_workspace.rs, app.rs, ui.rs

- เพิ่มตัวเลือก Chat / Plan ข้างช่องพิมพ์และ Open plan ใน Ctrl+P แสดงชื่อแผนและสถานะใน Thread ย้ายข้อความต้อนรับยาวไป Help เก็บไฟล์แนบเป็นชื่อย่อและจำนวน
- ผ่านเมื่อเปิดแผนโดยไม่พิมพ์คำสั่ง กลับ Chat แล้ว draft, caret และไฟล์แนบอยู่ครบ สลับ Thread ระหว่างรอแล้วผลกลับต้นทาง
- หาก provider ไม่รองรับ read-only ให้เลือกเขียนแผนเองหรือยืนยันเปลี่ยนเป็น Codex เก็บคำขอเดิมไว้ ไม่สลับผู้ให้บริการโดยพลการ

**S41 · แก้ Plan แบบรายการ** — plan_mode.rs ฝั่ง TUI และ DB

- เปิดแถวเพื่อแก้ชื่อ รายละเอียด และ “รอให้งานใดเสร็จก่อน” ใช้ checklist ชื่องาน เพิ่ม ลบ ทำซ้ำ และย้ายลำดับได้ แจ้งข้อผิดพลาดข้างแถว ถ้าผล AI ผิดรูปแบบให้ดูต้นฉบับ แก้ หรือขอจัดรูปแบบใหม่ ห้ามเรียก action จากเนื้อหาแผน
- ใช้ ID คงที่ใน editor แปลงกลับเป็น depends_on แบบ index เฉพาะเมื่อบันทึก ตรวจกราฟทั้งตอนบันทึกและก่อนสร้างงาน คงคำสั่ง /plan เดิมสำหรับผู้ใช้เดิม
- ผ่านเมื่อสลับลำดับแล้วงานยังรอรายการเดิม ลบงานที่ถูกอ้างอิงต้องแก้ความสัมพันธ์ก่อนบันทึก ป้องกันวงจรและอ้างตัวเอง เปิดแอปใหม่แล้วโหลดฉบับที่บันทึกได้

**S42 · ตรวจแผนและสร้างการ์ด** — aiboard-db/src/plan_mode.rs, app.rs, command_palette.rs

- แสดงจำนวนงานพร้อมเริ่ม งานที่รอ โปรเจกต์และผู้ให้บริการ แยก Approve plan → Create N tasks → Open Board การรันต้องกดแยก
- อ่าน executed_revision ใน PlanDraft เพิ่มตารางเชื่อม project, thread, plan, revision, ลำดับ และ task ID ใน transaction เดิม แผนเก่าที่ไม่มี mapping ให้เปิด Board ของโปรเจกต์ ห้ามเดาจากชื่อหรือสร้างซ้ำ
- ผูกการแก้ บันทึก อนุมัติ และสร้างงานกับ revision ที่เปิดจริง ถ้ามีฉบับใหม่ให้เก็บข้อความที่แก้ไว้และเสนอ Reload / Compare ตรวจซ้ำใน DB รวมถึงผล AI ที่กลับช้า
- ผ่านเมื่อไม่ต้องพิมพ์เลขรุ่น แก้แล้วต้องอนุมัติใหม่ กดซ้ำหรือเปิดสองหน้าต่างไม่สร้างซ้ำ เมื่อผิดพลาดต้องไม่มีการ์ดบางส่วนและยังไม่มีงานเริ่มรัน

**S43 · Task** — app.rs, ui.rs, app/task_execution.rs

- คง n แล้ว Enter สร้างด่วน เพิ่มทางเลือก Details ก่อนบันทึกเพื่อกรอก brief, ไฟล์, provider และงานที่ต้องรอ ใช้แผงเดียวกับ Edit รักษาข้อมูลที่ส่งมาจาก Files
- Backlog แสดง Run หรือเหตุผลที่ยังรันไม่ได้พร้อมทางไปงานต้นทาง ขณะรันแสดงเหตุการณ์ล่าสุด เวลา และเวลาที่เงียบ ครบ 30 วินาทีใช้ “No output for 30s” ไม่สรุปว่าค้าง
- Review ให้เห็น Diff, Request changes, Approve และรอบที่ตรวจ Done เสนอ Write wiki note แยกต่างหาก ผ่านเมื่อสร้างด่วนไม่เพิ่มขั้นตอน และอนุมัติได้เฉพาะผลล่าสุดที่ผ่าน

**S44 · Goal** — goal_ui.rs, app.rs

- เพิ่มทางเข้า Goals ใน Board ใช้รายการ L และ Inspector V เดิม รวมชื่อเป้าหมาย คำสั่งตรวจที่ตรวจพบ และ agent ในฟอร์มเดียว แยก Save goal กับ Save & start พร้อมแสดงคำสั่งและโฟลเดอร์จริง
- แสดงรอบที่ใช้ ผลตรวจล่าสุด เหตุผลที่หยุด และปุ่มถัดไปตามสถานะ เช่น Answer, Resume, Review diff หรือ Approve & merge
- ผ่านเมื่อบันทึกอย่างเดียวไม่เริ่ม process และตรวจ state version กับ verified tree ซ้ำก่อน merge ทุกครั้ง

**S45 · Memory** — ui.rs, app.rs, wiki_proposal.rs

- เพิ่มค้นหาและกรองชนิด แถวหลักใช้หัวข้อและที่มา เก็บคะแนนกราฟไว้ในรายละเอียด เมื่อมีต้นทางให้เปิด Task/Run ได้ ข้อมูลเก่าที่ไม่มีที่มาให้ระบุชัด
- แยกบันทึก Wiki ของโปรเจกต์จากการเสนอเปลี่ยนกฎ แสดง diff และขอบเขตผลกระทบก่อนส่งเข้า Proposals ยืนยันก่อนลบโดยแสดงชื่อรายการ
- ผ่านเมื่อกด a หรือ d ครั้งเดียวไม่เปลี่ยนกฎหรือลบข้อมูล Esc ยกเลิกได้และไม่เขียนไฟล์

### วิธีตรวจและส่งมอบ

1. เริ่ม S39 → S40 → S41 → S42 เป็นเส้นทางแรก จากนั้นทำ S43–S45 แยกกันได้ ย้ายการยืนยันก่อนลบหรือ Promote ของ S45 มาทำพร้อม S39 หากต้องการลดความเสี่ยงตั้งแต่รอบแรก
2. โจทย์ทดสอบก่อนและหลังเหมือนกัน “สร้าง 3 งาน ให้งานทดสอบรอสองงานแรก สลับลำดับสองงาน แล้วสร้างการ์ดโดยยังไม่เริ่มรัน” วัดเวลา จำนวนครั้งที่ย้อนกลับเพราะกดผิด และจำนวนครั้งที่ต้องเปิด Help ตั้งเป้าผู้ใช้ใหม่ 4 จาก 5 คนทำจบเอง ยังไม่มีผลวัดผู้ใช้จริง
3. เพิ่ม Rust tests แบบ failing first สำหรับ focus, draft ไทย, resize, การวางหลายบรรทัด, ข้อมูลว่าง, provider ล้มเหลว, สองหน้าต่างชนกัน, กดย้ำ และยกเลิก ใช้ TestBackend กับ PTY แยกโปรเจกต์ที่ 80×24 และ 120×40
4. ก่อนแก้ UI เก็บภาพ baseline แล้วเทียบหลังแก้ขนาดเดียวกัน รัน fmt, Clippy, workspace tests และ security ผ่าน adlc-gate ตาม CONSTRAINTS.md ตรวจสเปกกับผู้ใช้ก่อนเริ่มงานที่แตะ schema และขั้นอนุมัติ
