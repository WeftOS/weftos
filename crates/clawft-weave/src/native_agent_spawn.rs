//! Spawn a supervised native agent with the kernel agent loop: the body of
//! `agent.spawn`, shared with the mesh-bot host (Phase A) so a bot runs the
//! same loop with its grants in front of the same governance gate.

use clawft_kernel::{Kernel, KernelResult, SpawnRequest, SpawnResult};
use clawft_platform::NativePlatform;

/// The gate an agent runs under (nothing without `exochain`).
#[cfg(feature = "exochain")]
pub type AgentGate = Option<std::sync::Arc<dyn clawft_kernel::GateBackend>>;
/// The gate an agent runs under (nothing without `exochain`).
#[cfg(not(feature = "exochain"))]
pub type AgentGate = ();

/// Spawn `request` as a native agent. `wrap_gate` receives the gate the agent
/// would get (the project overlay, the kernel gate, or the fixed fallback
/// rules) and returns the one it runs under; `agent.spawn` passes it through,
/// the bot host puts the bot's grants in front of it.
pub fn spawn_native(
    k: &Kernel<NativePlatform>,
    request: SpawnRequest,
    wrap_gate: impl FnOnce(AgentGate) -> AgentGate,
) -> KernelResult<SpawnResult> {
    #[cfg(not(feature = "exochain"))]
    let _ = wrap_gate;
    // Create inbox via A2ARouter before spawning
    let a2a = k.a2a_router().clone();
    let cron = k.cron_service().clone();
    #[cfg(feature = "exochain")]
    let chain = k.chain_manager().cloned();

    // K3: Build ToolRegistry with reference implementations
    let tool_registry: std::sync::Arc<clawft_kernel::ToolRegistry> = {
        let mut registry = clawft_kernel::ToolRegistry::new();
        registry.register(std::sync::Arc::new(clawft_kernel::FsReadFileTool::new()));
        registry.register(std::sync::Arc::new(clawft_kernel::AgentSpawnTool::new(
            k.process_table().clone(),
        )));
        std::sync::Arc::new(registry)
    };

    // Use spawn_and_run to actually execute the agent work loop
    let process_table = k.process_table().clone();
    k.supervisor().spawn_and_run(request, {
        let a2a_clone = a2a.clone();
        let cron_clone = cron.clone();
        let pt_clone = process_table;
        let tool_reg_clone = tool_registry.clone();
        #[cfg(feature = "exochain")]
        let chain_clone = chain.clone();
        #[cfg(feature = "exochain")]
        let gate: Option<std::sync::Arc<dyn clawft_kernel::GateBackend>> = {
            use clawft_kernel::{GovernanceBranch, GovernanceGate, GovernanceRule, RuleSeverity};
            let mut g = GovernanceGate::new(0.8, false);
            if let Some(ref cm) = chain {
                g = g.with_chain(cm.clone());
            }
            g = g
                .add_rule(GovernanceRule {
                    id: "exec-guard".into(),
                    description: "Block high-risk exec actions".into(),
                    branch: GovernanceBranch::Judicial,
                    severity: RuleSeverity::Blocking,
                    active: true,
                    reference_url: None,
                    sop_category: None,
                    rule_type: Default::default(),
                    action_selector: None,
                    tool_selector: None,
                    force_on_match: false,
                    principal_selector: None,
                })
                .add_rule(GovernanceRule {
                    id: "cron-warn".into(),
                    description: "Warn on cron modifications".into(),
                    branch: GovernanceBranch::Executive,
                    severity: RuleSeverity::Warning,
                    active: true,
                    reference_url: None,
                    sop_category: None,
                    rule_type: Default::default(),
                    action_selector: None,
                    tool_selector: None,
                    force_on_match: false,
                    principal_selector: None,
                });
            // ADR-103 D8: a project kernel's spawned agents are gated by
            // its effective governance, not this fixed rule set.
            wrap_gate(
                k.governance_overlay()
                    .and(k.governance_gate().cloned())
                    .or_else(|| {
                        Some(std::sync::Arc::new(g)
                            as std::sync::Arc<dyn clawft_kernel::GateBackend>)
                    }),
            )
        };
        move |pid, cancel| {
            let inbox = a2a_clone.create_inbox(pid);
            async move {
                clawft_kernel::agent_loop::kernel_agent_loop(
                    pid,
                    cancel,
                    inbox,
                    a2a_clone,
                    cron_clone,
                    pt_clone,
                    Some(tool_reg_clone),
                    #[cfg(feature = "exochain")]
                    chain_clone,
                    #[cfg(feature = "exochain")]
                    gate,
                )
                .await
            }
        }
    })
}
