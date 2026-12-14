// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use std::os::fd::{FromRawFd, OwnedFd};

use jni::objects::{JObject, JObjectArray, JString};
use jni::{Env, JValue, jni_sig, jni_str};
use livi_core::removable::Granted;

pub struct Shared;

fn strings(env: &mut Env, array: JObject) -> jni::errors::Result<Option<Vec<String>>> {
    let array = JObjectArray::<JString>::cast_local(env, array)?;
    if array.is_null() {
        return Ok(None);
    }
    let mut out = Vec::new();
    for i in 0..array.len(env)? {
        out.push(array.get_element(env, i)?.try_to_string(env)?);
    }
    Ok(Some(out))
}

impl Granted for Shared {
    fn roots(&self) -> Vec<(String, String)> {
        let found = crate::activity::with(|env, activity| {
            let roots = env
                .call_method(
                    activity,
                    jni_str!("removable"),
                    jni_sig!("()[Ljava/lang/String;"),
                    &[],
                )?
                .l()?;
            strings(env, roots)
        });
        match found {
            Ok(Some(fields)) => fields
                .as_chunks::<2>()
                .0
                .iter()
                .map(|[root, name]| (root.clone(), name.clone()))
                .collect(),
            Ok(None) => Vec::new(),
            Err(e) => {
                eprintln!("[storage] no shared folders: {e}");
                Vec::new()
            }
        }
    }

    fn folders(&self) -> Vec<String> {
        crate::activity::with(|env, activity| {
            let folders = env
                .call_method(
                    activity,
                    jni_str!("sharedFolders"),
                    jni_sig!("()[Ljava/lang/String;"),
                    &[],
                )?
                .l()?;
            strings(env, folders)
        })
        .ok()
        .flatten()
        .unwrap_or_default()
    }

    fn list(&self, root: &str, path: &str) -> Option<Vec<(String, bool)>> {
        let entries = crate::activity::with(|env, activity| {
            let root = env.new_string(root)?;
            let path = env.new_string(path)?;
            let entries = env
                .call_method(
                    activity,
                    jni_str!("removableList"),
                    jni_sig!("(Ljava/lang/String;Ljava/lang/String;)[Ljava/lang/String;"),
                    &[JValue::Object(&root), JValue::Object(&path)],
                )?
                .l()?;
            strings(env, entries)
        })
        .ok()??;
        Some(
            entries
                .into_iter()
                .filter_map(|e| match e.split_at_checked(1)? {
                    ("d", name) => Some((name.to_string(), true)),
                    ("f", name) => Some((name.to_string(), false)),
                    _ => None,
                })
                .collect(),
        )
    }

    fn open(&self, root: &str, path: &str) -> Option<OwnedFd> {
        let fd = crate::activity::with(|env, activity| {
            let root = env.new_string(root)?;
            let path = env.new_string(path)?;
            env.call_method(
                activity,
                jni_str!("removableOpen"),
                jni_sig!("(Ljava/lang/String;Ljava/lang/String;)I"),
                &[JValue::Object(&root), JValue::Object(&path)],
            )?
            .i()
        })
        .ok()?;
        // SAFETY: Java detached the descriptor and hands its ownership over.
        (fd >= 0).then(|| unsafe { OwnedFd::from_raw_fd(fd) })
    }
}
