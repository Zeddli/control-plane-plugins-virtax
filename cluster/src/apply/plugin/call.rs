//! Calls of a plugin, by whoever may call the cluster. A command is a change:
//! every node does it at its place in the log, and it may write the plugin's
//! rows. A query is answered by the one node that is asked, from the state it
//! has, and writes nothing.

use lockstep_host::{CallKind, Hook, args_fit};
use lockstep_types::{Answer, Call, Value};
use prost::Message;

use super::super::{Answer as Done, Applied, Refusal, State};
use super::lifecycle::{ARGUMENTS, broken, installed, not_taken};
use super::{ASKING, Asking, caller_of, compiled, keep, unapplied};
use crate::asked::Envelope;
use crate::proto;
use crate::proto::plugin_answer::Row;
use crate::proto::{PluginMode, PluginValue};

/// Does a command of a plugin. When it refuses or fails, nothing is left of
/// it.
pub fn command(state: &mut State, change: proto::CallPlugin) -> Applied {
    let plugin = callable(state, &change, CallKind::Command)?;
    let answered = ASKING.with_borrow_mut(|asking| {
        let asking = asking.get_or_insert_default();
        let call = told(&asking.by, change);
        asking.calls(state, &plugin, CallKind::Command, &call)
    });
    let (answer, wrote) = answered.map_err(broken)??;
    keep(state, &plugin.id, wrote);
    Ok(Done::of(&answer))
}

/// Answers a query of a plugin from `state`, for whom `by` says and at the
/// time it says, or the log's when that is later.
///
/// # Errors
///
/// Why there is no answer: the plugin's own words among it.
pub fn queried(
    state: &State,
    change: proto::CallPlugin,
    by: Envelope,
) -> Result<proto::PluginAnswer, Refusal> {
    let plugin = callable(state, &change, CallKind::Query)?;
    let by = Envelope {
        at: by.at.max(state.plugin_clock()),
        ..by
    };
    let asking = Asking {
        aloud: true,
        ..Asking::default()
    };
    let answered = asking.calls(state, &plugin, CallKind::Query, &told(&by, change));
    // It is no change, so a node that cannot run it is behind nobody.
    let (answer, _) = answered.map_err(|why| unapplied(&why))??;
    Ok(answer)
}

/// The plugin a call is for, when it can be called for this: `kind` is what it
/// is called as.
fn callable(
    state: &State,
    change: &proto::CallPlugin,
    kind: CallKind,
) -> Result<proto::KeptPlugin, Refusal> {
    let plugin = installed(state, &change.plugin)?;
    let command = kind == CallKind::Command;
    let mut calls = plugin.manifest.iter().flat_map(|manifest| &manifest.calls);
    if !calls.any(|call| call.name == change.call && call.command == command) {
        return Err(no_such_call(&plugin, &change.call));
    }
    if plugin.mode() == PluginMode::Off {
        return Err(proto::PluginIsOff {
            plugin: plugin.name,
        }
        .into());
    }
    let args: Vec<Value> = change.args.iter().map(value).collect();
    args_fit(&args).map_err(|why| not_taken(ARGUMENTS, why))?;
    Ok(plugin)
}

/// The refusal of a call that `plugin` does not have.
pub fn no_such_call(plugin: &proto::KeptPlugin, call: &str) -> Refusal {
    let has = plugin
        .manifest
        .iter()
        .flat_map(|manifest| &manifest.calls)
        .map(|call| call.name.clone())
        .collect();
    proto::NoSuchPluginCall {
        plugin: plugin.name.clone(),
        call: String::from(call),
        has,
    }
    .into()
}

fn value(PluginValue { name, value }: &PluginValue) -> Value {
    Value {
        name: name.clone(),
        value: value.clone(),
    }
}

/// What a plugin is told of a call that came as `by`.
fn told(by: &Envelope, change: proto::CallPlugin) -> Vec<u8> {
    Call {
        name: change.call,
        args: change.args.iter().map(value).collect(),
        at: by.at,
        caller: caller_of(by),
    }
    .encode_to_vec()
}

/// What a call came to on a node that could run it: its answer and what it
/// wrote, or why there is none.
type Called = Result<(proto::PluginAnswer, lockstep_host::Wrote), Refusal>;

impl Asking {
    fn calls(
        &self,
        state: &State,
        plugin: &proto::KeptPlugin,
        kind: CallKind,
        call: &[u8],
    ) -> Result<Called, lockstep_host::Broken> {
        let module = compiled(state, plugin)?;
        let ran = self.counted(plugin, Hook::Call, || {
            module.call(kind, call, &self.seen(state, plugin))
        })?;
        Ok(match ran.answer {
            Ok(Answer {
                refused: Some(why), ..
            }) => Err(super::refused(plugin, Hook::Call, why)),
            Ok(Answer {
                refused: None,
                rows,
            }) => Ok((kept(rows), ran.wrote)),
            Err(failure) => Err(super::failed(plugin, Hook::Call, failure.to_string())),
        })
    }
}

fn kept(rows: Vec<lockstep_types::Record>) -> proto::PluginAnswer {
    let value = |Value { name, value }| PluginValue { name, value };
    proto::PluginAnswer {
        rows: rows
            .into_iter()
            .map(|row| Row {
                values: row.values.into_iter().map(value).collect(),
            })
            .collect(),
    }
}
