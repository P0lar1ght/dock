//! 每轮改动：改的文件按轮记下、算行数、出 diff、撤销；落盘后换一个实例照样读得出；撤回
//! （rewind）切掉的轮次作废。编辑工具按参数认；命令、插件工具、后台任务按盘上变了什么认，
//! 用户自己改的、切分支带出来的不算。

use std::collections::VecDeque;
use std::path::Path;
use std::sync::{Arc, Mutex};

use cordis::Context;
use dock_spine::{
    agent_loop, install_core, permissions, settings, turn_changes, workspace_tools, AppSettings,
    BoxFuture, FileChange, JobEnd, JobFinished, Jobs, Llm, LlmOutput, LogEvent, LoopHandle,
    PermissionMode, Permissions, PromptRequest, Sampler, Sessions, StreamDelta, ToolCall,
    ToolResult, ToolSpec, Tools, TurnChanges, TurnChangesChanged, TurnSummary, Via, AGENT_LOOP,
    JOBS, JOB_FINISHED, LLM, PERMISSIONS, PER_TAB_SERVICES, SESSIONS, SETTINGS, TOOLS,
    TURN_CHANGES, TURN_CHANGES_CHANGED,
};
use serde_json::json;

/// 每一轮先发排好的那批工具调用，再回一句话收尾。
#[derive(Default)]
struct Script {
    turns: Mutex<VecDeque<Vec<ToolCall>>>,
    /// 这一轮的工具已经发过了：下一次采样收尾。
    sent: Mutex<bool>,
}

impl Script {
    fn push(&self, calls: Vec<ToolCall>) {
        self.turns.lock().unwrap().push_back(calls);
    }
}

impl Sampler for Script {
    fn sample<'a>(
        &'a self,
        _request: PromptRequest,
        _on_delta: Box<dyn FnMut(StreamDelta) + Send + 'a>,
    ) -> BoxFuture<'a, LlmOutput> {
        Box::pin(async move {
            let mut sent = self.sent.lock().unwrap();
            if !*sent {
                if let Some(calls) = self.turns.lock().unwrap().pop_front() {
                    *sent = true;
                    return LlmOutput {
                        tool_calls: calls,
                        ..LlmOutput::default()
                    };
                }
            }
            *sent = false;
            LlmOutput {
                text: "改好了".into(),
                ..LlmOutput::default()
            }
        })
    }
}

fn edit(id: &str, path: &Path, old: &str, new: &str) -> ToolCall {
    ToolCall {
        id: id.into(),
        name: "search_replace".into(),
        arguments: json!({ "file_path": path, "old_string": old, "new_string": new }).to_string(),
    }
}

fn write(id: &str, path: &Path, contents: &str) -> ToolCall {
    ToolCall {
        id: id.into(),
        name: "write_file".into(),
        arguments: json!({ "target_file": path, "contents": contents }).to_string(),
    }
}

async fn boot(script: Arc<impl Sampler + 'static>) -> Context {
    let root = Context::new();
    install_core(&root).await.unwrap();
    root.plugin(settings(), ()).unwrap().wait().await.unwrap();
    root.require::<AppSettings>(SETTINGS)
        .unwrap()
        .set_permission_mode(PermissionMode::Allow);
    root.plugin(permissions(), ())
        .unwrap()
        .wait()
        .await
        .unwrap();
    root.plugin(dock_spine::turn(), ())
        .unwrap()
        .wait()
        .await
        .unwrap();
    root.plugin(dock_spine::jobs(), ())
        .unwrap()
        .wait()
        .await
        .unwrap();
    root.plugin(workspace_tools(), ())
        .unwrap()
        .wait()
        .await
        .unwrap();
    root.plugin(turn_changes(), ())
        .unwrap()
        .wait()
        .await
        .unwrap();
    root.provide(LLM, Llm::from_sampler(root.clone(), script))
        .unwrap();
    root.plugin(agent_loop(), ()).unwrap().wait().await.unwrap();
    root
}

async fn run(root: &Context, text: &str) {
    root.require::<LoopHandle>(AGENT_LOOP)
        .unwrap()
        .run(text)
        .await
        .unwrap();
}

/// 两轮各改一点：每轮的行数、diff 各算各的（第二轮的原文是第一轮改完的样子）；撤销只动
/// 还是那一轮改完样子的文件；落盘后另起一个实例读得出同样的结果。
#[tokio::test]
async fn edits_are_recorded_per_turn_and_revert_restores_what_is_still_ours() {
    let home = tempfile::tempdir().unwrap();
    let project = home.path().join("proj");
    std::fs::create_dir_all(&project).unwrap();
    let _env = dock_base::test_env::scoped()
        .set("DOCK_HOME", home.path().join("dock-home"))
        .set("DOCK_CUA_DRIVER", "off")
        .cwd(&project);
    let a = project.join("a.txt");
    let fresh = project.join("notes/new.md");
    std::fs::write(&a, "one\ntwo\nthree\n").unwrap();

    let script = Arc::new(Script::default());
    let root = boot(script.clone()).await;
    root.require::<Sessions>(SESSIONS).unwrap().attach_disk();
    let events: Arc<Mutex<Vec<usize>>> = Arc::default();
    let _listen = {
        let events = events.clone();
        root.on(TURN_CHANGES_CHANGED, move |c: &TurnChangesChanged| {
            events.lock().unwrap().push(c.ordinal)
        })
        .unwrap()
    };

    script.push(vec![
        edit("c1", &a, "two", "TWO"),
        write("c2", &fresh, "x\ny\n"),
    ]);
    run(&root, "改一下").await;
    script.push(vec![edit("c3", &a, "one", "ONE")]);
    run(&root, "再改").await;

    let changes = root.require::<TurnChanges>(TURN_CHANGES).unwrap();
    let turns = changes.list(&root);
    assert_eq!(turns.len(), 2, "{turns:#?}");
    let first = &turns[0];
    assert_eq!(first.ordinal, 0);
    assert_eq!((first.added, first.removed), (3, 1));
    let files: Vec<(&str, &str, usize, usize)> = first
        .files
        .iter()
        .map(|f| (f.path.as_str(), f.status, f.added, f.removed))
        .collect();
    assert_eq!(
        files,
        vec![("a.txt", "modified", 1, 1), ("notes/new.md", "added", 2, 0)]
    );
    let second = &turns[1];
    assert_eq!(second.ordinal, 1);
    assert_eq!((second.added, second.removed), (1, 1));
    let diff = changes.diff(&root, 1).unwrap();
    assert!(
        diff.contains("-one\n+ONE\n TWO\n"),
        "第二轮的原文是第一轮改完的：{diff}"
    );
    let diff = changes.diff(&root, 0).unwrap();
    assert!(diff.contains("new file mode"), "{diff}");
    assert!(diff.contains("+++ b/notes/new.md"), "{diff}");
    assert!(
        events.lock().unwrap().contains(&0) && events.lock().unwrap().contains(&1),
        "改了要发变化：{:?}",
        events.lock().unwrap()
    );

    // 撤销第一轮：a.txt 之后又被第二轮改过，不动；新建的文件删掉。
    let outcome = changes.revert(&root, 0).unwrap();
    assert_eq!(outcome.restored, vec!["notes/new.md".to_string()]);
    assert_eq!(outcome.conflicts.len(), 1, "{outcome:?}");
    assert_eq!(outcome.conflicts[0].0, "a.txt");
    assert!(!fresh.exists());
    assert!(changes.revert(&root, 0).is_err(), "撤过的不能再撤");
    // 撤销第二轮：恢复成第二轮开始时的样子。
    let outcome = changes.revert(&root, 1).unwrap();
    assert_eq!(outcome.restored, vec!["a.txt".to_string()]);
    assert_eq!(std::fs::read_to_string(&a).unwrap(), "one\nTWO\nthree\n");

    // 落盘了：另起一个实例（同一棵树、同一个会话）读出来一样，撤销标记也在。
    let reread = TurnChanges::new(root.clone()).list(&root);
    assert_eq!(reread, changes.list(&root));
    assert!(reread.iter().all(|t| t.reverted), "{reread:#?}");
}

/// 撤回到第二条消息：它和之后的轮次作废；之后再发一条，同一个序号是新的一轮，不混进旧记录。
#[tokio::test]
async fn rewind_drops_the_turns_it_cuts() {
    let home = tempfile::tempdir().unwrap();
    let project = home.path().join("proj");
    std::fs::create_dir_all(&project).unwrap();
    let _env = dock_base::test_env::scoped()
        .set("DOCK_HOME", home.path().join("dock-home"))
        .set("DOCK_CUA_DRIVER", "off")
        .cwd(&project);
    let a = project.join("a.txt");
    let b = project.join("b.txt");
    std::fs::write(&a, "a\n").unwrap();
    std::fs::write(&b, "b\n").unwrap();

    let script = Arc::new(Script::default());
    let root = boot(script.clone()).await;
    script.push(vec![edit("c1", &a, "a", "A")]);
    run(&root, "一").await;
    script.push(vec![edit("c2", &b, "b", "B")]);
    run(&root, "二").await;
    let changes = root.require::<TurnChanges>(TURN_CHANGES).unwrap();
    assert_eq!(changes.list(&root).len(), 2);

    root.require::<Sessions>(SESSIONS)
        .unwrap()
        .rewind_to_user(1)
        .unwrap();
    let turns = changes.list(&root);
    assert_eq!(turns.iter().map(|t| t.ordinal).collect::<Vec<_>>(), vec![0]);

    script.push(vec![edit("c3", &a, "A", "AA")]);
    run(&root, "换个说法").await;
    let turns = changes.list(&root);
    assert_eq!(turns.len(), 2, "{turns:#?}");
    let paths: Vec<&str> = turns[1].files.iter().map(|f| f.path.as_str()).collect();
    assert_eq!(paths, vec!["a.txt"], "旧的第二轮（b.txt）不该混进来");
}

/// 编辑跑到一半用户又发了一条消息（后台子代理、慢的编辑）：改动还归 pre 那一轮，不丢。
#[tokio::test]
async fn an_edit_spanning_a_new_user_message_stays_in_its_turn() {
    let home = tempfile::tempdir().unwrap();
    let project = home.path().join("proj");
    std::fs::create_dir_all(&project).unwrap();
    let _env = dock_base::test_env::scoped()
        .set("DOCK_HOME", home.path().join("dock-home"))
        .set("DOCK_CUA_DRIVER", "off")
        .cwd(&project);
    let a = project.join("a.txt");
    std::fs::write(&a, "a\n").unwrap();

    let script = Arc::new(Script::default());
    let root = boot(script.clone()).await;
    run(&root, "一").await;
    let changes = root.require::<TurnChanges>(TURN_CHANGES).unwrap();
    let args = json!({ "file_path": &a }).to_string();
    changes.before_edit(&root, "search_replace", &args);
    run(&root, "二").await;
    std::fs::write(&a, "A\n").unwrap();
    changes.after_edit(&root, "search_replace");

    let turns = changes.list(&root);
    assert_eq!(
        turns.iter().map(|t| t.ordinal).collect::<Vec<_>>(),
        vec![0],
        "{turns:#?}"
    );
    assert_eq!((turns[0].added, turns[0].removed), (1, 1));
}

/// 一次编辑只重新看它自己改的那个文件：这一轮记过的别的文件不跟着重读。
#[tokio::test]
async fn after_edit_only_refreshes_the_file_it_edited() {
    let home = tempfile::tempdir().unwrap();
    let project = home.path().join("proj");
    std::fs::create_dir_all(&project).unwrap();
    let _env = dock_base::test_env::scoped()
        .set("DOCK_HOME", home.path().join("dock-home"))
        .set("DOCK_CUA_DRIVER", "off")
        .cwd(&project);
    let a = project.join("a.txt");
    let b = project.join("b.txt");
    std::fs::write(&a, "a\n").unwrap();
    std::fs::write(&b, "b\n").unwrap();

    let script = Arc::new(Script::default());
    let root = boot(script.clone()).await;
    run(&root, "一").await;
    let changes = root.require::<TurnChanges>(TURN_CHANGES).unwrap();
    changes.before_edit(
        &root,
        "write_file",
        &json!({ "target_file": &b }).to_string(),
    );
    changes.after_edit(&root, "write_file");
    // b.txt 在编辑之外被改了；接下来这次只改 a.txt，不该顺手把 b.txt 的新样子记进来。
    std::fs::write(&b, "B\n").unwrap();
    changes.before_edit(
        &root,
        "search_replace",
        &json!({ "file_path": &a }).to_string(),
    );
    std::fs::write(&a, "A\n").unwrap();
    changes.after_edit(&root, "search_replace");

    let turns = changes.list(&root);
    let paths: Vec<&str> = turns[0].files.iter().map(|f| f.path.as_str()).collect();
    assert_eq!(paths, vec!["a.txt"], "{turns:#?}");
}

/// 重开会话（Dock 重启、GUI 重新打开它）：日志从盘上读回来，用户消息的时刻只精确到秒，
/// 记录里存的是活会话的微秒。不能因此把每一轮都当成「撤回作废」删掉——卡片没了，
/// 盘上的 `turn_changes/<序号>.json` 也没了，撤销再也做不了。读回来之后接着改，也照样记进那一轮。
#[tokio::test]
async fn reopened_session_keeps_its_turn_changes() {
    let home = tempfile::tempdir().unwrap();
    let project = home.path().join("proj");
    std::fs::create_dir_all(&project).unwrap();
    let _env = dock_base::test_env::scoped()
        .set("DOCK_HOME", home.path().join("dock-home"))
        .set("DOCK_CUA_DRIVER", "off")
        .cwd(&project);
    let a = project.join("a.txt");
    let b = project.join("b.txt");
    std::fs::write(&a, "one\ntwo\n").unwrap();
    std::fs::write(&b, "b\n").unwrap();

    let script = Arc::new(Script::default());
    let root = boot(script.clone()).await;
    root.require::<Sessions>(SESSIONS).unwrap().attach_disk();
    script.push(vec![edit("c1", &a, "two", "TWO")]);
    run(&root, "改一下").await;
    let before = root
        .require::<TurnChanges>(TURN_CHANGES)
        .unwrap()
        .list(&root);
    assert_eq!(before.len(), 1, "{before:#?}");
    let dir = root
        .require::<Sessions>(SESSIONS)
        .unwrap()
        .existing_session_dir()
        .unwrap()
        .join("turn_changes");
    assert!(dir.join("0.json").exists());

    // 新的一棵树 = 重启后的 Dock：从盘上恢复这个会话。
    let again = boot(Arc::new(Script::default())).await;
    let sessions = again.require::<Sessions>(SESSIONS).unwrap();
    sessions.attach_disk();
    assert!(sessions.resume_latest(), "盘上应该有这个会话");
    let changes = again.require::<TurnChanges>(TURN_CHANGES).unwrap();
    assert_eq!(changes.list(&again), before, "重开后记录还在");
    assert!(dir.join("0.json").exists(), "盘上的记录不能被删");
    assert!(changes.diff(&again, 0).unwrap().contains("-two\n+TWO\n"));

    // 恢复出来的会话里、还没发新消息时接着改（目标续跑、后台任务叫醒）：归到恢复出来的那一轮。
    changes.before_edit(
        &again,
        "search_replace",
        &json!({ "file_path": &b }).to_string(),
    );
    std::fs::write(&b, "B\n").unwrap();
    changes.after_edit(&again, "search_replace");
    let turns = changes.list(&again);
    let paths: Vec<&str> = turns[0].files.iter().map(|f| f.path.as_str()).collect();
    assert_eq!(paths, vec!["a.txt", "b.txt"], "{turns:#?}");
}

// ---- 编辑工具之外：命令、插件工具、后台任务 ----

/// 一个项目目录。
struct Lab {
    home: tempfile::TempDir,
}

impl Lab {
    fn new() -> Self {
        Self::at(tempfile::tempdir().unwrap())
    }

    /// 放在系统临时目录之外：命令里点名临时目录里的文件算草稿，不记。
    fn outside_temp() -> Self {
        Self::at(
            tempfile::Builder::new()
                .prefix(".turn-changes-")
                .tempdir_in(env!("CARGO_MANIFEST_DIR"))
                .unwrap(),
        )
    }

    fn at(home: tempfile::TempDir) -> Self {
        let lab = Self { home };
        std::fs::create_dir_all(lab.project()).unwrap();
        lab
    }

    fn project(&self) -> std::path::PathBuf {
        self.home.path().join("proj")
    }

    fn enter(&self) -> dock_base::test_env::EnvScope {
        dock_base::test_env::scoped()
            .set("DOCK_HOME", self.home.path().join("dock-home"))
            .set("DOCK_CUA_DRIVER", "off")
            .cwd(&self.project())
    }
}

fn git(dir: &Path, args: &[&str]) {
    let out = std::process::Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@t"])
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

fn put(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

fn bash(id: &str, command: &str) -> ToolCall {
    ToolCall {
        id: id.into(),
        name: "bash".into(),
        arguments: json!({ "command": command }).to_string(),
    }
}

/// `状态 路径 +增 -删`，按路径排。
fn lines(files: &[FileChange]) -> Vec<String> {
    let mut out: Vec<String> = files
        .iter()
        .map(|f| format!("{} {} +{} -{}", f.status, f.path, f.added, f.removed))
        .collect();
    out.sort_by_key(|l| l.split(' ').nth(1).unwrap().to_string());
    out
}

fn turns(root: &Context) -> Vec<TurnSummary> {
    root.require::<TurnChanges>(TURN_CHANGES)
        .unwrap()
        .list(root)
}

/// 一条命令改、建、删都认得出，`.gitignore` 挡住的产物不算；每个文件写明是哪次调用改的；
/// 撤销把它们全还回去，连删掉的目录和可执行位。
#[tokio::test]
async fn a_command_is_credited_with_everything_it_changed_on_disk() {
    let lab = Lab::new();
    let p = lab.project();
    let _env = lab.enter();
    git(&p, &["init", "-q"]);
    put(&p.join(".gitignore"), "out/\n");
    put(&p.join("src/a.txt"), "one\ntwo\nthree\n");
    put(&p.join("tools/run.sh"), "#!/bin/sh\necho hi\n");
    git(&p, &["add", "-A"]);
    git(&p, &["update-index", "--chmod=+x", "tools/run.sh"]);
    git(&p, &["commit", "-qm", "init"]);
    std::process::Command::new("chmod")
        .args(["+x", "tools/run.sh"])
        .current_dir(&p)
        .status()
        .unwrap();

    let script = Arc::new(Script::default());
    let root = boot(script.clone()).await;
    script.push(vec![
        edit("c1", &p.join("src/a.txt"), "one", "ONE"),
        bash(
            "c2",
            "sed -i.bak 's/two/TWO/' src/a.txt && rm src/a.txt.bak && mkdir -p gen out \
             && printf 'x\\ny\\n' > gen/new.txt && echo log > out/build.log && rm -r tools",
        ),
        bash("c3", "ls src"),
    ]);
    run(&root, "改").await;

    let all = turns(&root);
    assert_eq!(all.len(), 1, "{all:#?}");
    assert_eq!(
        lines(&all[0].files),
        [
            "added gen/new.txt +2 -0",
            "modified src/a.txt +2 -2",
            "deleted tools/run.sh +0 -2",
        ]
    );
    let a = all[0].files.iter().find(|f| f.path == "src/a.txt").unwrap();
    let by: Vec<_> = a
        .touches
        .iter()
        .map(|t| (t.call.as_str(), t.tool.as_str(), t.via, t.added, t.removed))
        .collect();
    assert_eq!(
        by,
        [
            ("c1", "search_replace", Via::Edit, 1, 1),
            ("c2", "bash", Via::Command, 1, 1)
        ]
    );
    let changes = root.require::<TurnChanges>(TURN_CHANGES).unwrap();
    let diff = changes.diff(&root, 0).unwrap();
    assert!(diff.contains("-one\n-two\n+ONE\n+TWO\n three\n"), "{diff}");

    let outcome = changes.revert(&root, 0).unwrap();
    assert!(outcome.conflicts.is_empty(), "{outcome:?}");
    assert_eq!(read(&p.join("src/a.txt")), "one\ntwo\nthree\n");
    assert!(!p.join("gen/new.txt").exists());
    assert_eq!(read(&p.join("tools/run.sh")), "#!/bin/sh\necho hi\n");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(p.join("tools/run.sh"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o111, 0o111, "可执行位也要还回去");
    }
}

/// 不是 git 仓库的项目、插件工具（看不出它要改什么）一样认。
#[tokio::test]
async fn plugin_tools_and_projects_without_git_are_covered() {
    let lab = Lab::new();
    let p = lab.project();
    let _env = lab.enter();
    put(&p.join("a.txt"), "a\n");
    let script = Arc::new(Script::default());
    let root = boot(script.clone()).await;
    let target = p.join("a.txt");
    let body: dock_spine::ToolBody = Arc::new(move |call: ToolCall| {
        let target = target.clone();
        Box::pin(async move {
            std::fs::write(target, "b\n").unwrap();
            ToolResult {
                call_id: call.id,
                name: call.name,
                content: "ok".into(),
                ..Default::default()
            }
        })
    });
    let _tool = root
        .require::<Tools>(TOOLS)
        .unwrap()
        .register(
            ToolSpec {
                name: "my_formatter".into(),
                description: "x".into(),
                parameters_json: r#"{"type":"object","properties":{}}"#.into(),
            },
            body,
        )
        .unwrap();
    script.push(vec![ToolCall {
        id: "c1".into(),
        name: "my_formatter".into(),
        arguments: "{}".into(),
    }]);
    run(&root, "格式化").await;
    let all = turns(&root);
    assert_eq!(lines(&all[0].files), ["modified a.txt +1 -1"]);
    assert_eq!(all[0].files[0].touches[0].tool, "my_formatter");
}

/// 会话目录放在别的仓库里、又被那个仓库忽略（草稿目录）：外层仓库的账本看不见它，单独算。
#[tokio::test]
async fn a_scratch_dir_ignored_by_an_outer_repo_is_its_own_workspace() {
    let lab = Lab::new();
    let p = lab.project();
    let _env = lab.enter();
    git(lab.home.path(), &["init", "-q"]);
    put(&lab.home.path().join(".gitignore"), "proj/\n");
    let script = Arc::new(Script::default());
    let root = boot(script.clone()).await;
    script.push(vec![bash("c1", "echo x > note.txt")]);
    run(&root, "写").await;
    assert_eq!(lines(&turns(&root)[0].files), ["added note.txt +1 -0"]);
    assert!(p.join("note.txt").exists());
}

/// 用户自己改的不赖给 agent：两次调用之间改的、等批准的时候改的都不记。同一个文件 agent 和
/// 用户都改过：记 agent 那几笔，但不撤销——撤了会把用户的一起冲掉。
#[tokio::test]
async fn the_users_own_edits_are_not_the_agents() {
    let lab = Lab::new();
    let p = lab.project();
    let _env = lab.enter();
    git(&p, &["init", "-q"]);
    for f in ["a.txt", "mine.txt", "waiting.txt"] {
        put(&p.join(f), "0\n");
    }
    git(&p, &["add", "-A"]);
    git(&p, &["commit", "-qm", "init"]);
    let script = Arc::new(Script::default());
    let root = boot(script.clone()).await;
    script.push(vec![bash("c1", "echo 1 >> a.txt")]);
    run(&root, "一").await;

    // 两轮之间用户改了两个文件，其中一个是 agent 改过的。
    put(&p.join("mine.txt"), "user\n");
    put(&p.join("a.txt"), "0\n1\nuser\n");
    root.require::<AppSettings>(SETTINGS)
        .unwrap()
        .set_permission_mode(PermissionMode::Ask);
    script.push(vec![bash("c2", "echo 2 >> a.txt")]);
    let perms = root.require::<Permissions>(PERMISSIONS).unwrap();
    let waiting = p.join("waiting.txt");
    let approve = async {
        while perms.front().is_none() {
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        put(&waiting, "user\n");
        perms.resolve(dock_base::acp::PermissionOptionKind::AllowOnce);
    };
    tokio::join!(run(&root, "二"), approve);

    let all = turns(&root);
    assert_eq!(lines(&all[0].files), ["modified a.txt +1 -0"]);
    assert_eq!(lines(&all[1].files), ["modified a.txt +1 -0"], "{all:#?}");

    // 同一轮里夹着用户改的：不撤。
    root.require::<AppSettings>(SETTINGS)
        .unwrap()
        .set_permission_mode(PermissionMode::Allow);
    let changes = root.require::<TurnChanges>(TURN_CHANGES).unwrap();
    let edit_args =
        |new: &str| json!({ "target_file": p.join("mine.txt"), "contents": new }).to_string();
    changes.before_edit(&root, "write_file", &edit_args("agent\n"));
    put(&p.join("mine.txt"), "agent\n");
    changes.after_edit(&root, "write_file");
    put(&p.join("mine.txt"), "agent\nuser again\n");
    changes.before_edit(&root, "write_file", &edit_args(""));
    put(&p.join("mine.txt"), "agent\nuser again\nagent\n");
    changes.after_edit(&root, "write_file");
    let outcome = changes.revert(&root, 1).unwrap();
    assert_eq!(outcome.restored, ["a.txt"]);
    assert_eq!(outcome.conflicts[0].0, "mine.txt", "{outcome:?}");
    assert_eq!(read(&p.join("mine.txt")), "agent\nuser again\nagent\n");
    assert_eq!(read(&p.join("a.txt")), "0\n1\nuser\n", "用户那一行还在");
}

/// 命令伸到工作区外面：`cd` 过去的别的仓库、点了名的单个文件都认；被忽略但点了名的已有文件
/// 也认，没点名的产物不认。
#[tokio::test]
async fn changes_outside_the_project_are_found_by_what_the_command_names() {
    let lab = Lab::outside_temp();
    let p = lab.project();
    let _env = lab.enter();
    git(&p, &["init", "-q"]);
    put(&p.join(".gitignore"), ".env\nout/\n");
    put(&p.join(".env"), "K=1\n");
    put(&p.join("out/old.log"), "x\n");
    let other = lab.home.path().join("other");
    put(&other.join("lib.txt"), "x\n");
    git(&other, &["init", "-q"]);
    let rc = lab.home.path().join("settings.rc");
    put(&rc, "a=1\n");

    let script = Arc::new(Script::default());
    let root = boot(script.clone()).await;
    script.push(vec![
        bash("c1", "cd ../other && for f in *.txt; do echo y >> $f; done"),
        bash(
            "c2",
            "echo K=2 > .env; echo y >> out/old.log; touch out/new.log",
        ),
        bash("c3", &format!("echo b=2 >> '{}'", rc.display())),
    ]);
    run(&root, "改").await;
    let all = turns(&root);
    let by: Vec<(String, String)> = all[0]
        .files
        .iter()
        .map(|f| {
            let name = f.abs.file_name().unwrap().to_str().unwrap().to_string();
            (f.touches[0].call.clone(), name)
        })
        .collect();
    let want = [
        ("c1", "lib.txt"),
        ("c2", ".env"),
        ("c2", "old.log"),
        ("c3", "settings.rc"),
    ]
    .map(|(c, f)| (c.to_string(), f.to_string()));
    assert_eq!(by, want);
}

/// 工作区里套着的仓库：命令没提到它，里面改了的照样算；`cd` 进普通子目录不会记两遍；克隆来的、
/// 整个删掉的各说一句；当场建的新项目，文件一个个列。
#[tokio::test(flavor = "multi_thread")]
async fn repos_inside_the_project_are_followed() {
    let lab = Lab::new();
    let _env = lab.enter();
    let p = lab.project();
    let origin = lab.home.path().join("origin");
    for (dir, file) in [(&origin, "lib.txt"), (&p.join("lib"), "a.txt")] {
        put(&dir.join(file), "1\n");
        git(dir, &["init", "-q"]);
        git(dir, &["add", "-A"]);
        git(dir, &["commit", "-qm", "init"]);
    }
    put(&p.join("bump.sh"), "echo 2 >> lib/a.txt\n");
    put(&p.join("docs/x.md"), "x\n");
    let script = Arc::new(Script::default());
    let root = boot(script.clone()).await;

    script.push(vec![
        bash("c1", "sh bump.sh"),
        bash("c2", &format!("cd {}/docs && echo y >> x.md", p.display())),
    ]);
    run(&root, "升一下").await;
    let all = turns(&root);
    assert_eq!(
        lines(&all[0].files),
        ["modified docs/x.md +1 -0", "modified lib/a.txt +1 -0"]
    );
    for file in &all[0].files {
        assert_eq!(file.touches.len(), 1, "{file:?}");
        assert_eq!(file.touches[0].added, 1, "{file:?}");
    }

    script.push(vec![
        bash("c3", &format!("git clone -q {} vendor", origin.display())),
        bash(
            "c4",
            "mkdir app && cd app && git init -q && echo hi > main.txt",
        ),
        bash("c5", "rm -rf lib"),
    ]);
    run(&root, "换一批").await;
    let all = turns(&root);
    assert_eq!(lines(&all[1].files), ["added app/main.txt +1 -0"]);
    let git: Vec<_> = all[1]
        .git
        .iter()
        .map(|g| (g.call.as_str(), g.op.as_str(), g.files, g.dir.as_deref()))
        .collect();
    assert_eq!(
        git,
        [
            ("c3", "clone", 1, Some("vendor")),
            ("c5", "remove", 1, Some("lib"))
        ]
    );
}

/// 切分支带出来的几十个文件不是「改了文件」，只记一句；改完就提交、再切走的，卡片上照样有。
#[tokio::test]
async fn moving_between_commits_is_not_editing() {
    let lab = Lab::new();
    let p = lab.project();
    let _env = lab.enter();
    git(&p, &["init", "-q", "-b", "main"]);
    put(&p.join("a.txt"), "main\n");
    git(&p, &["add", "-A"]);
    git(&p, &["commit", "-qm", "init"]);
    git(&p, &["checkout", "-qb", "side"]);
    put(&p.join("a.txt"), "side\n");
    put(&p.join("b.txt"), "side\n");
    git(&p, &["add", "-A"]);
    git(&p, &["commit", "-qm", "side"]);

    let script = Arc::new(Script::default());
    let root = boot(script.clone()).await;
    script.push(vec![
        bash(
            "c1",
            "echo more >> b.txt && git -c user.name=t -c user.email=t@t commit -qam more",
        ),
        bash("c2", "git checkout -q main"),
    ]);
    run(&root, "提交再切回去").await;
    let all = turns(&root);
    assert_eq!(lines(&all[0].files), ["modified b.txt +1 -0"], "{all:#?}");
    let moved: Vec<_> = all[0]
        .git
        .iter()
        .map(|g| (g.call.as_str(), g.op.as_str(), g.files))
        .collect();
    assert_eq!(moved, [("c2", "checkout", 2)]);
}

/// `mv` 之后再改两笔：是一个文件换了名字，不是删一个加一个。
#[tokio::test]
async fn a_moved_file_is_one_change() {
    let lab = Lab::new();
    let p = lab.project();
    let _env = lab.enter();
    let body: String = (0..40).map(|i| format!("line {i}\n")).collect();
    put(&p.join("src/old.ts"), &body);
    let script = Arc::new(Script::default());
    let root = boot(script.clone()).await;
    script.push(vec![
        bash("c1", "mkdir -p lib && mv src/old.ts lib/new.ts"),
        edit("c2", &p.join("lib/new.ts"), "line 3\n", "line three\n"),
    ]);
    run(&root, "搬").await;
    let all = turns(&root);
    assert_eq!(
        lines(&all[0].files),
        ["modified lib/new.ts +1 -1"],
        "{all:#?}"
    );
    assert_eq!(all[0].files[0].renamed_from.as_deref(), Some("src/old.ts"));
    let each: Vec<_> = all[0].files[0]
        .touches
        .iter()
        .map(|t| (t.call.as_str(), t.added, t.removed))
        .collect();
    assert_eq!(
        each,
        [("c1", 0, 0), ("c2", 1, 1)],
        "光挪地方不算加了整个文件"
    );
    let changes = root.require::<TurnChanges>(TURN_CHANGES).unwrap();
    let diff = changes.diff(&root, 0).unwrap();
    assert!(
        diff.contains(
            "rename from src/old.ts\nrename to lib/new.ts\n--- a/src/old.ts\n+++ b/lib/new.ts\n@@ "
        ),
        "{diff}"
    );
    changes.revert(&root, 0).unwrap();
    assert_eq!(read(&p.join("src/old.ts")), body);
    assert!(!p.join("lib/new.ts").exists());
}

fn background(id: &str, command: &str) -> ToolCall {
    ToolCall {
        id: id.into(),
        name: "bash".into(),
        arguments: json!({ "command": command, "is_background": true }).to_string(),
    }
}

async fn until(what: &str, ready: impl Fn() -> bool) {
    for _ in 0..1000 {
        if ready() {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    panic!("等不到：{what}");
}

/// 后台任务跑完了，它改的算起它的那一轮，哪怕那一轮早结束了；被停掉的（开发服务器）不算。
#[tokio::test]
async fn a_background_task_counts_for_the_turn_that_started_it() {
    let lab = Lab::new();
    let p = lab.project();
    let _env = lab.enter();
    git(&p, &["init", "-q"]);
    put(&p.join("a.txt"), "a\n");
    let script = Arc::new(Script::default());
    let root = boot(script.clone()).await;
    let ends: Arc<Mutex<Vec<JobEnd>>> = Arc::default();
    let _listen = {
        let ends = ends.clone();
        root.on(JOB_FINISHED, move |d: &JobFinished| {
            ends.lock().unwrap().push(d.end.clone())
        })
        .unwrap()
    };
    script.push(vec![background(
        "gen",
        "while [ ! -f go ]; do sleep 0.02; done; rm go; echo gen > gen.txt",
    )]);
    run(&root, "后台生成").await;
    script.push(vec![background(
        "dev",
        "while :; do echo dev > dev.txt; sleep 0.02; done",
    )]);
    run(&root, "起开发服务器").await;
    assert!(turns(&root).iter().all(|t| t.ordinal != 0), "还没生成呢");

    put(&p.join("go"), "");
    until("生成任务退出", || !ends.lock().unwrap().is_empty()).await;
    let first = turns(&root).into_iter().find(|t| t.ordinal == 0).unwrap();
    assert!(
        lines(&first.files).contains(&"added gen.txt +1 -0".to_string()),
        "{first:#?}"
    );
    assert_eq!(first.files[0].touches[0].via, Via::Background);
    assert_eq!(first.files[0].touches[0].call, "gen");

    put(&p.join("a.txt"), "user while dev runs\n");
    let jobs = root.require::<Jobs>(JOBS).unwrap();
    let dev = jobs.infos().into_iter().find(|j| !j.done).unwrap().id;
    jobs.kill(&dev).await;
    until("开发服务器停下", || ends.lock().unwrap().len() == 2).await;
    let all = turns(&root);
    let touched: Vec<&str> = all
        .iter()
        .flat_map(|t| &t.files)
        .map(|f| f.path.as_str())
        .collect();
    assert!(!touched.contains(&"a.txt"), "{touched:?}");
}

/// 停止时等不及它收尾就扔下的调用：改到哪算哪，也记下来。
#[tokio::test]
async fn an_abandoned_call_still_leaves_its_changes() {
    let lab = Lab::new();
    let p = lab.project();
    let _env = lab.enter();
    git(&p, &["init", "-q"]);
    let script = Arc::new(Script::default());
    let root = boot(script.clone()).await;
    run(&root, "一").await;
    let target = p.join("half.txt");
    let body: dock_spine::ToolBody = Arc::new(move |_| {
        let target = target.clone();
        Box::pin(async move {
            std::fs::write(target, "half\n").unwrap();
            std::future::pending().await
        })
    });
    let tools = root.require::<Tools>(TOOLS).unwrap();
    let _tool = tools
        .register(
            ToolSpec {
                name: "stuck".into(),
                description: "x".into(),
                parameters_json: r#"{"type":"object","properties":{}}"#.into(),
            },
            body,
        )
        .unwrap();
    let call = ToolCall {
        id: "s1".into(),
        name: "stuck".into(),
        arguments: "{}".into(),
    };
    let gave_up = tokio::time::timeout(
        std::time::Duration::from_secs(1),
        tools.execute_on(&root, call),
    )
    .await;
    assert!(gave_up.is_err());
    // 下一轮收尾时补记，仍然算原来那一轮的。
    run(&root, "二").await;
    let all = turns(&root);
    assert_eq!(all[0].ordinal, 0);
    assert_eq!(lines(&all[0].files), ["added half.txt +1 -0"], "{all:#?}");
}

/// 命令正跑着，用户在 Dock 里存了一个文件：不算命令改的。
#[tokio::test]
async fn files_the_user_saves_in_dock_meanwhile_are_left_out() {
    let lab = Lab::new();
    let p = lab.project();
    let _env = lab.enter();
    git(&p, &["init", "-q"]);
    put(&p.join("mine.txt"), "0\n");
    let script = Arc::new(Script::default());
    let root = boot(script.clone()).await;
    script.push(vec![bash(
        "c1",
        "touch started; while [ ! -f go ]; do sleep 0.02; done; rm go started; echo x > made.txt",
    )]);
    let user = async {
        until("命令开跑", || p.join("started").exists()).await;
        put(&p.join("mine.txt"), "user\n");
        root.require::<TurnChanges>(TURN_CHANGES)
            .unwrap()
            .user_wrote(&[p.join("mine.txt")]);
        put(&p.join("go"), "");
    };
    tokio::join!(run(&root, "跑"), user);
    assert_eq!(lines(&turns(&root)[0].files), ["added made.txt +1 -0"]);
}

/// 用户说什么就拿它当命令跑，跑完收尾。几个会话同时跑也各跑各的。
struct RunsWhatYouSay;

impl Sampler for RunsWhatYouSay {
    fn sample<'a>(
        &'a self,
        request: PromptRequest,
        _on_delta: Box<dyn FnMut(StreamDelta) + Send + 'a>,
    ) -> BoxFuture<'a, LlmOutput> {
        Box::pin(async move {
            let last =
                |e: &&LogEvent| matches!(e, LogEvent::User(_) | LogEvent::ToolExecute { .. });
            match request.history.iter().rfind(last) {
                Some(LogEvent::User(said)) => LlmOutput {
                    tool_calls: vec![bash("run", &said.to_string())],
                    ..LlmOutput::default()
                },
                _ => LlmOutput {
                    text: "好了".into(),
                    ..LlmOutput::default()
                },
            }
        })
    }
}

/// 同一个 Dock 里的第二个会话。
async fn second_session(root: &Context) -> Context {
    let mut page = root.clone();
    for name in PER_TAB_SERVICES {
        page = page.isolate(name);
    }
    let sessions = Sessions::tab(page.clone(), 2);
    sessions.attach_disk();
    page.provide(SESSIONS, sessions).unwrap();
    for step in [settings(), permissions(), dock_spine::turn(), agent_loop()] {
        page.plugin(step, ()).unwrap().wait().await.unwrap();
        if let Some(settings) = page.get::<AppSettings>(SETTINGS) {
            settings.set_permission_mode(PermissionMode::Allow);
        }
    }
    page
}

/// 两个会话同时在一个项目里跑命令：谁的命令指着哪个目录，改动就算谁的，不管哪个先跑完。
/// 实在分不清的标上「说不准」，撤销不动它——别把另一个会话的活儿冲掉。
#[tokio::test(flavor = "multi_thread")]
async fn sessions_running_at_once_do_not_take_each_others_changes() {
    let lab = Lab::new();
    let _env = lab.enter();
    let p = lab.project();
    git(&p, &["init", "-q"]);
    put(&p.join(".gitignore"), "sig/\n");
    for dir in ["a", "b", "sig"] {
        std::fs::create_dir_all(p.join(dir)).unwrap();
    }
    put(&p.join("one.sh"), "echo 1 > p1.txt\n");
    put(&p.join("two.sh"), "echo 2 > p2.txt\n");
    // 两边各是一个仓库，而且从符号链接走进去：同一个地方的两种写法要认得是一个。
    for dir in ["a", "b"] {
        git(&p.join(dir), &["init", "-q"]);
    }
    #[cfg(unix)]
    std::os::unix::fs::symlink(&p, lab.home.path().join("link")).unwrap();
    let link = lab.home.path().join("link").display().to_string();
    let first = boot(Arc::new(RunsWhatYouSay)).await;
    first.require::<Sessions>(SESSIONS).unwrap().attach_disk();
    let second = second_session(&first).await;
    let wait = |sig: &str| format!("until [ -f {sig} ]; do sleep 0.02; done");

    // 第一个会话的文件在第二个会话的命令跑着的时候写出来，第二个先跑完。
    let one = format!(
        "cd {link}/a && {} && echo 1 > one.txt && touch ../sig/wrote && {}",
        wait("../sig/both"),
        wait("../sig/over")
    );
    let two = format!(
        "cd {link}/b && touch ../sig/both && {} && echo 2 > two.txt",
        wait("../sig/wrote")
    );
    let (_, ()) = tokio::join!(run(&first, &one), async {
        run(&second, &two).await;
        put(&p.join("sig/over"), "");
    });
    assert_eq!(lines(&turns(&first)[0].files), ["added a/one.txt +1 -0"]);
    assert_eq!(lines(&turns(&second)[0].files), ["added b/two.txt +1 -0"]);
    assert!(!turns(&first)[0].files[0].unsure && !turns(&second)[0].files[0].unsure);

    // 都在项目根上跑脚本，看不出谁写的。
    let one = format!(
        "{} && sh one.sh && touch sig/wrote2 && {}",
        wait("sig/both2"),
        wait("sig/over2")
    );
    let two = format!("touch sig/both2 && {} && sh two.sh", wait("sig/wrote2"));
    let (_, ()) = tokio::join!(run(&first, &one), async {
        run(&second, &two).await;
        put(&p.join("sig/over2"), "");
    });
    let second_turn = &turns(&second)[1];
    assert_eq!(
        lines(&second_turn.files),
        ["added p1.txt +1 -0", "added p2.txt +1 -0"]
    );
    assert!(second_turn.files.iter().all(|f| f.unsure));
    let undone = second
        .require::<TurnChanges>(TURN_CHANGES)
        .unwrap()
        .revert(&second, 1)
        .unwrap();
    assert!(undone.restored.is_empty(), "{undone:?}");
    assert_eq!(undone.conflicts.len(), 2, "{undone:?}");
    assert_eq!(read(&p.join("p1.txt")), "1\n");
}
