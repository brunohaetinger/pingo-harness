//! Executable decision graphs (HarnessMM-inspired) — kept strictly separate
//! from knowledge. An EDG is a versioned sequence of resolved tool decisions
//! for a task family, each with guards (the state it was decided in) and the
//! outcome it produced. Reuse is only allowed when guards hold, and any
//! deviation hands control back to the model.

use crate::gateway::REUSABLE_TOOLS;
use crate::store::{NewEvent, Store};
use crate::util::new_id;
use anyhow::Result;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Guards {
    /// Workspace content hash (shell) or "mem:<rev>" (memory_search) observed before the action.
    pub pre_state: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Expected {
    pub exit_code: i32,
    pub output_hash: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EdgNode {
    pub id: String,
    pub step: i64,
    pub tool: String,
    pub args: Value,
    pub guards: Guards,
    pub expected: Expected,
}

impl EdgNode {
    fn same_decision(&self, o: &EdgNode) -> bool {
        self.tool == o.tool && self.args == o.args && self.guards == o.guards && self.expected == o.expected
    }
}

pub fn active_nodes(store: &Store, family: &str) -> Result<Vec<EdgNode>> {
    store.read(|c| {
        let mut st = c.prepare(
            "SELECT id, step, tool, args, guards, expected FROM edg_nodes
             WHERE family=?1 AND status='active' ORDER BY step",
        )?;
        let rows = st.query_map([family], |r| {
            let args: String = r.get(3)?;
            let guards: String = r.get(4)?;
            let expected: String = r.get(5)?;
            Ok(EdgNode {
                id: r.get(0)?,
                step: r.get(1)?,
                tool: r.get(2)?,
                args: serde_json::from_str(&args).unwrap_or(Value::Null),
                guards: serde_json::from_str(&guards).unwrap_or(Guards { pre_state: String::new() }),
                expected: serde_json::from_str(&expected)
                    .unwrap_or(Expected { exit_code: i32::MIN, output_hash: String::new() }),
            })
        })?;
        rows.collect()
    })
}

fn latest_version(store: &Store, family: &str) -> Result<i64> {
    store.read(|c| {
        c.query_row("SELECT COALESCE(MAX(version), 0) FROM edg_nodes WHERE family=?1", [family], |r| r.get(0))
    })
}

/// Mine an EDG version from a successful process trace: the leading run of
/// reusable decisions (shell / memory_search) in execution order. Stops at the
/// first non-reusable action, since skipping it would change semantics.
/// Returns None if the trace adds nothing new.
pub fn mine(store: &Store, process_id: &str, family: &str) -> Result<Option<NewEvent>> {
    let receipts = store.events(Some(process_id), Some("exec.receipt"))?;
    let mut nodes = Vec::new();
    for (i, r) in receipts.iter().enumerate() {
        let p = &r.payload;
        let tool = p["tool"].as_str().unwrap_or("");
        if !REUSABLE_TOOLS.contains(&tool) {
            break;
        }
        nodes.push(EdgNode {
            id: new_id("edgn"),
            step: i as i64,
            tool: tool.to_string(),
            args: p["args"].clone(),
            guards: Guards { pre_state: p["pre_state"].as_str().unwrap_or("").to_string() },
            expected: Expected {
                exit_code: p["exit_code"].as_i64().unwrap_or(-1) as i32,
                output_hash: p["output_hash"].as_str().unwrap_or("").to_string(),
            },
        });
    }
    if nodes.is_empty() {
        return Ok(None);
    }
    // When every action of the run was reusable, the final model request is a
    // pure function of the objective and those outputs: record the answer so a
    // run that reproduces them exactly can skip that request too.
    let final_answer = if nodes.len() == receipts.len() {
        let answer = store
            .events(Some(process_id), Some("task.completed"))?
            .last()
            .and_then(|e| e.payload["result"].as_str().map(str::to_string));
        answer.map(|a| {
            json!({"answer": a, "after_nodes": nodes.len(),
                   "post_state": receipts.last().map(|r| r.payload["post_state"].clone()).unwrap_or(Value::Null)})
        })
    } else {
        None
    };
    let active = active_nodes(store, family)?;
    if active.len() == nodes.len()
        && active.iter().zip(&nodes).all(|(a, b)| a.same_decision(b))
        && (final_answer.is_none() || active_final(store, family)?.is_some())
    {
        return Ok(None);
    }
    let version = latest_version(store, family)? + 1;
    Ok(Some(NewEvent::new(
        Some(process_id),
        "edg.version",
        json!({"graph_id": new_id("edg"), "family": family, "version": version,
               "source_process": process_id, "nodes": nodes, "final": final_answer}),
    )))
}

/// The recorded final answer of the active EDG version of a family, if its
/// source run consisted only of reusable actions.
pub fn active_final(store: &Store, family: &str) -> Result<Option<Value>> {
    Ok(store
        .events(None, Some("edg.version"))?
        .into_iter()
        .rev()
        .find(|e| e.payload["family"] == family)
        .map(|e| e.payload["final"].clone())
        .filter(|f| !f.is_null()))
}
