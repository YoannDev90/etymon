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
        RaftAction::Epoch { advance } => match advance {
            Some(epoch) => Request::Advance { epoch },
            None => Request::Epoch,
        },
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
        Response::Epoch { epoch } => epoch_report(epoch, false, json_output),
        Response::Advanced { epoch } => epoch_report(epoch, true, json_output),
        Response::Error(message) => bail!("{message}"),
        other => bail!("unexpected response from the daemon: {other:?}"),
    }
}

fn epoch_report(epoch: u64, advanced: bool, json_output: bool) -> Result<()> {
    if json_output {
        json::emit(&json::value(
            "raft",
            json!({"epoch": epoch, "advanced": advanced}),
        ))
    } else {
        println!("{epoch}");
        Ok(())
    }
}
