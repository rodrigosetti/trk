use crate::Global;
use crate::env::Env;

pub(crate) fn serve(g: &Global, issue: &str, actor: &str, agent: &str) -> anyhow::Result<()> {
    let env = Env::new(g)?;
    let args = trk_mcp::McpArgs {
        db: env.db.clone(),
        config: env.config.clone(),
        opts: env.store_opts()?,
        base: env.base(),
        project_root: env.root.clone(),
        user: env.user.clone(),
        issue: issue.to_string(),
        actor: actor.to_string(),
        agent: agent.to_string(),
    };
    trk_mcp::serve(args, move |issue| {
        let _ = crate::run::mark_closed_issue(&env, issue);
    })
}
