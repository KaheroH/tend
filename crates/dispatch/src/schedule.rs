//! `tend schedule <type>`: what a timer runs instead of the job itself. It only creates the task;
//! the dispatcher runs the job when `scheduled` comes, so forgelink shows the run on the plan and
//! moving or deleting the task there moves or cancels the run.

use color_eyre::eyre::{Result, bail};
use tend::{Registry, Trigger, uda};

use crate::taskw::Task;

#[tracing::instrument(skip(registry, task), fields(trace_id = %trace_id), err(Display))]
pub fn schedule(registry: &Registry, task: &Task, ty_name: &str, at: &str, trace_id: &str) -> Result<String> {
    let Some(ty) = registry.types.get(ty_name) else {
        bail!("no type {ty_name:?} in {}", Registry::path().display());
    };
    if ty.on != Trigger::Schedule {
        bail!("type {ty_name:?} is on = {:?}, not \"schedule\"", ty.on);
    }
    // One waiting run per type: if the last one hasn't started (you moved it, say), it stands.
    let pending = task.export(&["status:pending", &format!("{}:{ty_name}", uda::TYPE)])?;
    if let Some(waiting) = pending.iter().find(|t| crate::taskw::s(t, uda::STATE).is_empty()) {
        let uuid = crate::taskw::s(waiting, "uuid");
        tracing::info!(%uuid, ty = %ty_name, "a run of this type is already waiting: not adding another, so a run you moved or held stays as you left it");
        return Ok(format!("already waiting: {uuid}"));
    }
    let description = if ty.description.is_empty() { format!("Run {ty_name}") } else { ty.description.clone() };
    let args = vec![
        description,
        format!("project:life.actions.{}", ty.app),
        format!("{}:{ty_name}", uda::TYPE),
        format!("{}:task", uda::STAGE),
        format!("{}:{trace_id}", uda::TRACE),
        format!("scheduled:{at}"),
    ];
    let uuid = task.add(&args)?;
    tracing::info!(%uuid, ty = %ty_name, %at, "scheduled run created");
    Ok(uuid)
}
