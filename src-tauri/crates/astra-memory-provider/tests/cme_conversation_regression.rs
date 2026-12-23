//! Fixed conversation-set regression.
//!
//! Eight scenarios evaluating CME extraction, recall, update and isolation
//! through the real pipeline: `engine.ingest → process_pending(force) →
//! provider.search` (or `engine.recall_in_scope` where the frozen provider
//! shape has no scope parameter).
//!
//! Every test asserts not only *that* something is recalled but *what*:
//! exact content, kind, and that no unrelated memory leaks into the
//! injection.

use std::sync::{Arc, Mutex};

use astra_core::memory::{MemoryEntry, MemoryProvider, MemoryScope};
use astra_memory::cme::compactor::{ConversationMessage, MessageRole};
use astra_memory::cme::engine::MemoryEngine;
use astra_memory::cme::extract::MemoryExtractor;
use astra_memory::cme::model::{MemoryCandidate, MemoryKind, MemoryRelation, RelationKind};
use astra_memory::cme::store::{InMemoryStore, Result as CmeResult};
use astra_memory_provider::CmeMemoryProvider;
use async_trait::async_trait;

type Engine = MemoryEngine<InMemoryStore>;
type Provider = CmeMemoryProvider<InMemoryStore>;

fn msg(id: &str, role: MessageRole, content: &str) -> ConversationMessage {
    ConversationMessage {
        id: id.into(),
        thread_id: String::new(), // engine.ingest stamps the thread id
        role,
        content: content.into(),
        created_at: 0,
    }
}

fn setup() -> (Arc<Engine>, Provider) {
    let engine = Arc::new(MemoryEngine::new(InMemoryStore::new()));
    let provider = CmeMemoryProvider::new(Arc::clone(&engine));
    (engine, provider)
}

async fn converse(engine: &Engine, thread: &str, messages: Vec<ConversationMessage>) {
    engine.ingest(thread, messages);
    engine.process_pending(true).await.unwrap();
}

/// Extractor stub replaying pre-queued candidates — drives the pipeline with
/// controlled extraction output (supersede scenario) without a model.
struct QueueExtractor {
    queue: Arc<Mutex<Vec<MemoryCandidate>>>,
}

#[async_trait]
impl MemoryExtractor for QueueExtractor {
    async fn extract(
        &self,
        thread_id: &str,
        _messages: &[ConversationMessage],
    ) -> CmeResult<Vec<MemoryCandidate>> {
        let drained: Vec<MemoryCandidate> = self
            .queue
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .drain(..)
            .collect();
        Ok(drained
            .into_iter()
            .map(|mut c| {
                c.source_thread_id = thread_id.to_string();
                c
            })
            .collect())
    }
}

fn setup_with_queue() -> (Arc<Engine>, Provider, Arc<Mutex<Vec<MemoryCandidate>>>) {
    let queue = Arc::new(Mutex::new(Vec::new()));
    let engine = Arc::new(
        MemoryEngine::new(InMemoryStore::new()).with_extractor(Box::new(QueueExtractor {
            queue: Arc::clone(&queue),
        })),
    );
    let provider = CmeMemoryProvider::new(Arc::clone(&engine));
    (engine, provider, queue)
}

fn candidate(content: &str, kind: MemoryKind) -> MemoryCandidate {
    MemoryCandidate {
        content: content.into(),
        kind,
        source_thread_id: String::new(), // stamped by QueueExtractor
        source_message_ids: vec![],
        project_id: None,
        confidence: 0.9,
        relations: Vec::new(),
        supersedes_entity: None,
    }
}

// ---------------------------------------------------------------------------
// 1. 普通闲聊不会产生大量长期记忆（正对照：偏好仍能提炼）。
// ---------------------------------------------------------------------------
#[tokio::test]
async fn chitchat_compressed_but_never_recallable() {
    let (engine, provider) = setup();
    converse(
        &engine,
        "t1",
        vec![
            msg("m1", MessageRole::User, "今天天气真不错啊，哈哈"),
            msg("m2", MessageRole::Assistant, "是啊，适合出门走走呢。"),
            msg("m3", MessageRole::User, "嗯嗯好的，那先这样啦"),
        ],
    )
    .await;

    // Session got compressed (context restoration exists) ...
    let summary = engine
        .summary("t1")
        .await
        .unwrap()
        .expect("summary written");
    assert!(!summary.summary.is_empty());

    // ...but none of it enters recallable long-term memory.
    assert!(provider
        .search("天气 出门", None, 10)
        .await
        .unwrap()
        .is_empty());
    assert!(provider.search("这样", None, 10).await.unwrap().is_empty());

    // Positive control: a real preference in another thread IS extracted —
    // the filter is about value, not a broken pipeline.
    converse(
        &engine,
        "t2",
        vec![msg(
            "m1",
            MessageRole::User,
            "以后所有回答都用简体中文，不要夹英文。",
        )],
    )
    .await;
    let hits = provider.search("简体中文", None, 10).await.unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].metadata["kind"], serde_json::json!("preference"));
}

// ---------------------------------------------------------------------------
// 2. 明确表达的长期偏好能够跨会话召回。
// ---------------------------------------------------------------------------
#[tokio::test]
async fn explicit_preference_recalled_across_sessions() {
    let (engine, provider) = setup();
    converse(
        &engine,
        "session-a",
        vec![msg(
            "m1",
            MessageRole::User,
            "以后所有回答都用简体中文，不要夹英文。",
        )],
    )
    .await;

    // A brand-new session recovers exactly the preference — nothing else.
    let hits = provider.search("简体中文", None, 10).await.unwrap();
    assert_eq!(hits.len(), 1, "exactly one hit, no junk injection");
    assert!(hits[0].content.contains("简体中文"));
    assert_eq!(hits[0].metadata["kind"], serde_json::json!("preference"));
}

// ---------------------------------------------------------------------------
// 3. 多轮讨论最终确认的架构决策能够被准确恢复。
// ---------------------------------------------------------------------------
#[tokio::test]
async fn confirmed_decision_recovered_in_later_session() {
    let (engine, provider) = setup();
    converse(
        &engine,
        "session-b",
        vec![
            msg("m1", MessageRole::User, "我们在讨论用哪个检索方案。"),
            msg("m2", MessageRole::Assistant, "可选的有向量索引和全文索引。"),
            msg(
                "m3",
                MessageRole::User,
                "决定：采用 SQLite FTS5 作为检索方案。",
            ),
        ],
    )
    .await;

    let hits = provider.search("检索方案", None, 10).await.unwrap();
    assert_eq!(hits.len(), 1);
    assert!(hits[0].content.contains("SQLite FTS5"));
    assert_eq!(hits[0].metadata["kind"], serde_json::json!("decision"));

    // The inconclusive discussion must NOT have become a memory of its own.
    assert!(provider
        .search("向量索引", None, 10)
        .await
        .unwrap()
        .is_empty());
}

// ---------------------------------------------------------------------------
// 4. 工具调用得到的已验证结果能够在后续复用。
// ---------------------------------------------------------------------------
#[tokio::test]
async fn tool_verified_result_reused_later() {
    let (engine, provider) = setup();
    converse(
        &engine,
        "session-c",
        vec![msg(
            "m1",
            MessageRole::Tool,
            "pandoc 安装完成，已验证路径 /opt/homebrew/bin/pandoc 可用",
        )],
    )
    .await;

    let hits = provider.search("pandoc", None, 10).await.unwrap();
    assert_eq!(hits.len(), 1);
    assert!(hits[0].content.contains("/opt/homebrew/bin/pandoc"));
    assert_eq!(hits[0].metadata["kind"], serde_json::json!("experience"));
}

// ---------------------------------------------------------------------------
// 5. 同一事实重复写入不会产生重复记忆。
// ---------------------------------------------------------------------------
#[tokio::test]
async fn repeated_fact_write_not_duplicated() {
    let (_, provider) = setup();
    let make_entry = || {
        let mut metadata = serde_json::Map::new();
        metadata.insert("kind".into(), serde_json::json!("fact"));
        MemoryEntry {
            id: String::new(),
            scope: MemoryScope::User,
            content: "这个项目上下文窗口使用注意力机制压缩".into(),
            created_at: 0,
            metadata,
        }
    };
    let first = provider.store(make_entry()).await.unwrap();
    let second = provider.store(make_entry()).await.unwrap();
    assert_eq!(
        first.id, second.id,
        "identical write must reinforce, not duplicate"
    );

    let hits = provider.search("注意力机制", None, 10).await.unwrap();
    assert_eq!(hits.len(), 1);
}

// ---------------------------------------------------------------------------
// 6. 新事实可以取代旧事实，但旧记录仍可追溯（不在当前事实集中）。
// ---------------------------------------------------------------------------
#[tokio::test]
async fn new_fact_supersedes_old_which_leaves_current_set() {
    let (engine, provider, queue) = setup_with_queue();

    // Round 1: old fact enters long-term memory.
    queue
        .lock()
        .unwrap()
        .push(candidate("部署端口是 8080", MemoryKind::Fact));
    converse(
        &engine,
        "session-d",
        vec![msg("m1", MessageRole::User, "检查一下部署配置")],
    )
    .await;
    let old = provider.search("8080", None, 10).await.unwrap();
    assert_eq!(old.len(), 1);
    let old_id = old[0].id.clone();

    // Round 2: the correction carries an explicit supersede intent.
    let mut new_candidate = candidate("部署端口改为 9090", MemoryKind::Fact);
    new_candidate.relations.push(MemoryRelation {
        source_id: "pending".into(),
        target_id: old_id.clone(),
        kind: RelationKind::Supersedes,
        confidence: 0.9,
    });
    queue
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .push(new_candidate);
    converse(
        &engine,
        "session-d",
        vec![msg("m2", MessageRole::User, "端口改好了")],
    )
    .await;

    // Current fact set: only the new port. The old one must NOT be injected.
    let hits = provider.search("端口", None, 10).await.unwrap();
    assert_eq!(hits.len(), 1);
    assert!(hits[0].content.contains("9090"));
    assert!(!hits[0].content.contains("8080"));

    // The stale fact alone is also gone from recall ...
    assert!(provider.search("8080", None, 10).await.unwrap().is_empty());

    // ...while staying traceable in the store (history, not deletion —
    // version-chain integrity is asserted in cme::consolidate unit tests;
    // here we pin the recall-visible consequence: excluded from injection).
    let summary_decisions_kept = engine.summary("session-d").await.unwrap().unwrap();
    assert!(!summary_decisions_kept.summary.is_empty());
}

// ---------------------------------------------------------------------------
// 7. 不同项目之间不会错误共享项目私有记忆。
// ---------------------------------------------------------------------------
#[tokio::test]
async fn project_memories_do_not_leak_across_projects() {
    let (engine, provider) = setup();
    let store_project = |subject: &str, content: &str| {
        let mut metadata = serde_json::Map::new();
        metadata.insert("subject_id".into(), serde_json::json!(subject));
        metadata.insert("kind".into(), serde_json::json!("fact"));
        MemoryEntry {
            id: String::new(),
            scope: MemoryScope::Project,
            content: content.into(),
            created_at: 0,
            metadata,
        }
    };
    provider
        .store(store_project("alpha", "alpha 项目用 Tauri 打包"))
        .await
        .unwrap();
    provider
        .store(store_project("beta", "beta 项目用 Electron 打包"))
        .await
        .unwrap();

    // Unscoped search: project-private memories never leak.
    assert!(provider.search("打包", None, 10).await.unwrap().is_empty());
    // Scope search without metadata targets the "default" project: neither.
    assert!(provider
        .search("打包", Some(MemoryScope::Project), 10)
        .await
        .unwrap()
        .is_empty());

    // Engine-level scoped recall: each project sees exactly its own memory.
    let alpha = engine
        .recall_in_scope(Some("alpha"), "打包", 10)
        .await
        .unwrap();
    assert_eq!(alpha.len(), 1);
    assert!(alpha[0].memory.content.contains("Tauri"));
    let beta = engine
        .recall_in_scope(Some("beta"), "打包", 10)
        .await
        .unwrap();
    assert_eq!(beta.len(), 1);
    assert!(beta[0].memory.content.contains("Electron"));
}

// ---------------------------------------------------------------------------
// 8. Session 作用域不会意外变成全局记忆。
// ---------------------------------------------------------------------------
#[tokio::test]
async fn session_scope_isolated_from_all_other_scopes() {
    let (_, provider) = setup();
    provider
        .store(entry_session("本次会话生成的报告提纲"))
        .await
        .unwrap();

    // Never visible in unscoped / user / project queries.
    assert!(provider.search("提纲", None, 10).await.unwrap().is_empty());
    assert!(provider
        .search("提纲", Some(MemoryScope::User), 10)
        .await
        .unwrap()
        .is_empty());
    assert!(provider
        .search("提纲", Some(MemoryScope::Project), 10)
        .await
        .unwrap()
        .is_empty());

    // Only the explicit session search reaches it.
    let hits = provider
        .search("提纲", Some(MemoryScope::Session), 10)
        .await
        .unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].content, "本次会话生成的报告提纲");
}

fn entry_session(content: &str) -> MemoryEntry {
    MemoryEntry {
        id: String::new(),
        scope: MemoryScope::Session,
        content: content.into(),
        created_at: 0,
        metadata: serde_json::Map::new(),
    }
}

// 9. 多来源 ingest：助手最终回答只进摘要、永不成记忆；工具成功结果进摘要
//    且成记忆。对应宿主事件采集（RunCompleted / ToolCallCompleted）。
// ---------------------------------------------------------------------------
#[tokio::test]
async fn multi_source_ingest_summary_vs_memory_split() {
    let (engine, provider) = setup();

    // Simulate what the host collects from one run: user ask, assistant
    // final text, one verified tool result. Assistant text "claims" a fact —
    // per the unverified-source rule it must NOT become a memory.
    converse(
        &engine,
        "session-h",
        vec![
            msg("m1", MessageRole::User, "帮我确认一下系统里的 pandoc 路径"),
            msg(
                "m2",
                MessageRole::Assistant,
                "我觉得 pandoc 应该在 /usr/bin/pandoc，大概是这个位置。",
            ),
            msg(
                "m3",
                MessageRole::Tool,
                "which pandoc: 成功，已验证实际路径 /opt/homebrew/bin/pandoc",
            ),
        ],
    )
    .await;

    // Summary retains the conversation flow (assistant text included).
    let summary = engine.summary("session-h").await.unwrap().unwrap();
    assert!(summary.summary.contains("pandoc"));

    // The verified tool path is recallable...
    let hits = provider.search("pandoc", None, 10).await.unwrap();
    assert_eq!(hits.len(), 1);
    assert!(hits[0].content.contains("/opt/homebrew/bin/pandoc"));
    assert_eq!(hits[0].metadata["kind"], serde_json::json!("experience"));

    // ...but the assistant's guess is NOT stored as any memory.
    assert!(!hits[0].content.contains("/usr/bin/pandoc"));
    assert!(provider
        .search("/usr/bin", None, 10)
        .await
        .unwrap()
        .is_empty());
}

// 10. 优先级及时性：含决策线索的批次立刻成记忆，无需凑满阈值；纯闲聊
//     批次留在队列里等待后续压缩。对应宿主 has_priority_pending 门控。
// ---------------------------------------------------------------------------
#[tokio::test]
async fn priority_cue_processes_immediately_while_chitchat_waits() {
    let engine = Arc::new(MemoryEngine::with_config(
        InMemoryStore::new(),
        astra_memory::cme::engine::MemoryEngineConfig {
            compress_threshold_msgs: 5,
            recall_limit: 5,
            summary_mode: astra_memory::cme::engine::SummaryMode::Rules,
            task_ttl_days: Some(30),
        },
    ));
    let provider = CmeMemoryProvider::new(Arc::clone(&engine));

    // Chit-chat first: below threshold, stays pending, no memory.
    engine.ingest(
        "session-i",
        vec![msg("m1", MessageRole::User, "今天天气真不错啊，出去走走")],
    );
    assert!(!engine.has_priority_pending());
    engine.process_pending(false).await.unwrap();
    assert!(provider.search("天气", None, 10).await.unwrap().is_empty());
    assert_eq!(engine.pending_count(), 1);

    // A decision cue arrives: priority gate says process now, even though
    // the batch (2 messages) is still below the threshold of 5.
    engine.ingest(
        "session-i",
        vec![msg("m2", MessageRole::User, "决定：记忆引擎用 CME 方案")],
    );
    assert!(engine.has_priority_pending());
    engine.process_pending(true).await.unwrap();
    assert_eq!(engine.pending_count(), 0);

    let hits = provider.search("CME 方案", None, 10).await.unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].metadata["kind"], serde_json::json!("decision"));
}

// 11. 工具失败 → 修复经验：失败原因进摘要（不成记忆）；修复后成功的结果
//     才进记忆。对应宿主 ToolCallFailed 采集（[tool failed] 前缀）。
// ---------------------------------------------------------------------------
#[tokio::test]
async fn tool_failure_goes_to_summary_fix_only_after_success() {
    let (engine, provider) = setup();
    converse(
        &engine,
        "session-j",
        vec![
            // Failure event as the host collects it (error string only).
            msg(
                "m1",
                MessageRole::Tool,
                "[tool failed] shell_execute: command not found: pandoc",
            ),
            // Later, the fix is verified via a successful tool run.
            msg(
                "m2",
                MessageRole::Tool,
                "shell_execute 改用 /opt/homebrew/bin/pandoc 后成功，转换完成已验证",
            ),
        ],
    )
    .await;

    // Summary records both the failure and the fix (future context).
    let summary = engine.summary("session-j").await.unwrap().unwrap();
    assert!(summary.summary.contains("not found"));
    assert!(summary.summary.contains("homebrew"));

    // Memory holds only the verified fix, never the raw failure.
    let hits = provider
        .search("/opt/homebrew/bin/pandoc", None, 10)
        .await
        .unwrap();
    assert_eq!(hits.len(), 1);
    assert!(!hits[0].content.contains("[tool failed]"));
    assert!(provider
        .search("command not found", None, 10)
        .await
        .unwrap()
        .is_empty());
}

// 12. 项目绑定注入：宿主 ProjectBoundProvider 让 core 的 scope=None 搜索
//     变成「全局偏好 + 本项目记忆」，他项目记忆仍不可见。
// ---------------------------------------------------------------------------
#[tokio::test]
async fn project_bound_provider_injects_global_plus_project() {
    let (engine, _) = setup();
    let provider = Arc::new(CmeMemoryProvider::new(Arc::clone(&engine)));
    let bound = astra_memory_provider::ProjectBoundProvider::new(
        Arc::clone(&provider),
        Some("astra".into()),
    );

    // Global preference + two project-scoped facts (host set_thread_scope
    // route: memory.project_id = summary.project_id).
    provider
        .store(entry_user("用户偏好简洁、避免过度设计"))
        .await
        .unwrap();
    engine
        .remember(astra_memory::cme::engine::RememberRequest {
            content: "astra 桌面端使用 tauri v2".into(),
            kind: MemoryKind::Fact,
            project_id: Some("astra".into()),
            thread_id: None,
        })
        .await
        .unwrap();
    engine
        .remember(astra_memory::cme::engine::RememberRequest {
            content: "campus ai 使用 rust gateway".into(),
            kind: MemoryKind::Fact,
            project_id: Some("campus".into()),
            thread_id: None,
        })
        .await
        .unwrap();

    // Bound search (what core actually sends — scope=None) finds the
    // project fact AND the global preference.
    let hits = bound.search("tauri", None, 10).await.unwrap();
    assert_eq!(hits.len(), 1);
    assert!(hits[0].content.contains("tauri v2"));

    let hits = bound.search("简洁", None, 10).await.unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].scope, MemoryScope::User);

    // The other project's private memory never crosses in.
    let hits = bound.search("gateway", None, 10).await.unwrap();
    assert!(hits.is_empty());
}

// ---------------------------------------------------------------------------
// 13. 多轮讨论后推翻决策：提议不失效旧决定，明确推翻建版本链，当前召回
//     只含新决定，历史保留可审计。全程走真实提炼管线（RuleExtractor），
//     不依赖手动注入关系。
// ---------------------------------------------------------------------------
#[tokio::test]
async fn decision_reversal_supersedes_old_decision_proposal_does_not() {
    let (engine, provider) = setup();

    // 第 1 轮：决定使用 SQLite。
    converse(
        &engine,
        "session-db",
        vec![msg(
            "m1",
            MessageRole::User,
            "决定：项目使用 SQLite 保存任务数据",
        )],
    )
    .await;
    let hits = provider
        .search("SQLite 保存任务数据", None, 10)
        .await
        .unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].metadata["kind"], serde_json::json!("decision"));

    // 边界：只是提议、尚未确认 —— 旧决定必须仍是当前事实，召回不变。
    converse(
        &engine,
        "session-db",
        vec![msg(
            "m2",
            MessageRole::User,
            "我们在考虑换成 PostgreSQL，还没定",
        )],
    )
    .await;
    let hits = provider
        .search("SQLite 保存任务数据", None, 10)
        .await
        .unwrap();
    assert_eq!(
        hits.len(),
        1,
        "a mere proposal must never invalidate a confirmed decision"
    );
    assert!(hits[0].content.contains("SQLite"));
    assert_eq!(hits[0].metadata["kind"], serde_json::json!("decision"));

    // 第 2 轮：明确推翻（决策 cue + 否定实体 "SQLite"）。
    converse(
        &engine,
        "session-db",
        vec![msg(
            "m3",
            MessageRole::User,
            "决定：改用 PostgreSQL 保存任务数据，不再用 SQLite 了",
        )],
    )
    .await;

    // 当前召回（断言 3）：只剩新决定；旧 SQLite 决定退出当前事实集，
    // 不与新事实同时作为有效结论注入。
    let hits = provider
        .search("PostgreSQL 保存任务数据", None, 10)
        .await
        .unwrap();
    let decisions: Vec<_> = hits
        .iter()
        .filter(|h| h.metadata["kind"] == serde_json::json!("decision"))
        .collect();
    assert_eq!(decisions.len(), 1, "only the new decision is current");
    assert!(decisions[0].content.contains("PostgreSQL"));

    // 旧决定单独召回也不出现（断言 3 补充：不被排在前面、不被注入）。
    // 注意：新决定正文本身含 "SQLite"（作为否定对象）且含 "保存任务
    // 数据"，token_overlap 词法检索必然同时命中新决定——正确断言是
    // "旧决定不在结果中"，而不是"结果为空"。
    let hits = provider
        .search("SQLite 保存任务数据", None, 10)
        .await
        .unwrap();
    assert!(
        !hits
            .iter()
            .any(|h| h.content.contains("决定：项目使用 SQLite")),
        "superseded decision must leave the current recall set"
    );
    assert!(
        hits.iter()
            .all(|h| h.metadata["kind"] != serde_json::json!("decision")
                || h.content.contains("PostgreSQL")),
        "every current decision hit must be the new PostgreSQL decision"
    );

    // 新会话（无摘要可依，仅凭长期记忆）恢复最终决定（断言 4）：
    // 召回不依赖线程摘要，新会话的 provider.search 与这里是同一存储、
    // 同一冻结接口（scope=None，与 core 实际调用形状一致）。
    // 注意：token_overlap 词法限制——query 必须嵌入与记忆正文重叠的词
    // ，纯中文问句必 miss。用 "保存任务数据"
    // 而非 "PostgreSQL"：新旧决定正文都含它，但旧决定已被 superseded
    // 过滤，恰好验证"只恢复当前决定"而不把答案报在 query 里。
    let hits = provider
        .search("最终决定 保存任务数据 什么数据库", None, 10)
        .await
        .unwrap();
    assert!(
        hits.iter().any(|h| h.content.contains("PostgreSQL")),
        "a fresh session must recover the final decision from memory"
    );
    assert!(
        hits.iter()
            .all(|h| !(h.metadata["kind"] == serde_json::json!("decision")
                && h.content.contains("SQLite")
                && !h.content.contains("PostgreSQL"))),
        "the old decision must never be injected as a current conclusion"
    );
}

fn entry_user(content: &str) -> MemoryEntry {
    MemoryEntry {
        id: String::new(),
        scope: MemoryScope::User,
        content: content.into(),
        created_at: 0,
        metadata: serde_json::Map::new(),
    }
}
