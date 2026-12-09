//! Inspecting and changing the Raft cluster through the local daemon.

use anyhow::{Result, bail};
use etymon_daemon::{Request, Response};
use serde_json::json;

use crate::json;
use crate::{RaftAction, remote};

pub fn run(action: RaftAction, json_output: bool) -> Result<()> {
    let socket = remote::ensure()
        .ok_or_else(|| anyhow::anyhow!("no daemon is running; start `etymon daemon`"))?;
    let request = match action {
        RaftAction::Members => Request::Members,
        RaftAction::AddNode { id, address } => Request::AddNode { id, address },
        RaftAction::RemoveNode { id } => Request::RemoveNode { id },
    };
    match etymon_daemon::call(&socket, &request)? {
        Response::Members(members) => {
            if json_output {
                let entries: Vec<_> = members
                    .iter()
                    .map(|member| {
                        json!({
                            "id": member.id,
                            "address": member.address,
                            "voter": member.voter,
                            "leader": member.leader,
                        })
                    })
                    .collect();
                json::emit(&json::value("raft", json!({"members": entries})))?;
            } else {
                for member in &members {
                    let role = if member.voter { "voter" } else { "learner" };
                    let leader = if member.leader { " leader" } else { "" };
                    println!("{} {} {role}{leader}", member.id, member.address);
                }
            }
            Ok(())
        }
        Response::NodeAdded { id } => {
            if json_output {
                json::emit(&json::value("raft", json!({"id": id, "added": true})))?;
            } else {
                println!("node {id} added");
            }
            Ok(())
        }
        Response::NodeRemoved { id } => {
            if json_output {
                json::emit(&json::value("raft", json!({"id": id, "removed": true})))?;
            } else {
                println!("node {id} removed");
            }
            Ok(())
        }
        Response::Error(message) => bail!("{message}"),
        other => bail!("unexpected response from the daemon: {other:?}"),
    }
}
