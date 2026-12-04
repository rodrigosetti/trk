//! trk-agent: agent definitions, prompt rendering, harness profiles and launch specs.

pub mod agent;
pub mod check;
pub mod harness;
pub mod plan;
pub mod plan_harness;
pub mod plan_prompt;
pub mod prompt;
pub mod routing;

pub use agent::{AgentDef, load_agent, load_agents};
