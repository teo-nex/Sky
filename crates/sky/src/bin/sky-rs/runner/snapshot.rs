// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

use super::*;

impl Run<'_> {
    pub(super) fn seal(&self) -> Result<contract::Documents, String> {
        let Self {
            trace, run, public, ..
        } = self;
        let Plan {
            selection,
            scope,
            baselines,
            project,
            commands,
            goal,
            task_text,
            ..
        } = &self.plan;
        let Plan {
            engine,
            timeout,
            max_context_bytes,
            ..
        } = self.plan;
        let task_file = self.opts.one("task-file");
        let snapshot_started = Instant::now();
        run_event(
            trace,
            "snapshot_start",
            vec![
                ("selected_files", n(selection.files.len() as u64)),
                ("writable_files", n(scope.writable.len() as u64)),
            ],
        );
        let snapshot_result = snapshot_files(public, selection);
        phase_done(trace, "snapshot", snapshot_started, snapshot_result.is_ok());
        snapshot_result?;
        if let Some(name) = task_file {
            if baselines.get(name) != selection.files.get(name).map(|v| &v.sha256) {
                return Err("Task file changed during snapshot".into());
            }
            util::save_json_unsynced(
                &run.join("TASK-INPUT.json"),
                &contract::task_input_document(name, &baselines[name]),
            )?;
        }
        let baseline_pairs: Vec<(String, String)> = baselines
            .iter()
            .map(|(name, sha)| (name.clone(), sha.clone()))
            .collect();
        util::save_json_unsynced(
            &run.join("SELECTION.json"),
            &contract::selection_document(
                project,
                &baseline_pairs,
                selection.snapshot_scope(),
                commands,
                engine,
            ),
        )?;

        let docs = contract::TaskSpec {
            files: &selection.names(),
            writable: &scope.writable,
            commands: commands,
            timeout,
            requirement: if task_file.is_some() { goal } else { task_text },
            requirement_source: task_file.unwrap_or("user"),
            goal: goal,
            context_bytes: max_context_bytes,
        }
        .build()?;
        util::save_json_unsynced(&run.join("draft.json"), &docs.draft.to_json_value())?;
        util::save_json_unsynced(&run.join("operator.json"), &docs.policy.to_json_value())?;
        let seal_started = Instant::now();
        run_event(trace, "seal_start", vec![]);
        let sealed_result = contract::seal(public, &docs, baselines);
        phase_done(trace, "seal", seal_started, sealed_result.is_ok());
        let sealed = sealed_result?;
        util::write_new_unsynced(&run.join("task.contract"), sealed.as_bytes(), 0o600)?;

        Ok(docs)
    }
}
fn snapshot_files(public: &Path, selection: &Selection) -> Result<(), String> {
    let mut parents = BTreeSet::new();
    for name in selection.files.keys() {
        let target = public.join(name);
        if let Some(parent) = target.parent() {
            if parent != public {
                parents.insert(parent.to_path_buf());
            }
        }
    }
    for parent in &parents {
        util::ensure_dir(parent, 0o755)?;
    }

    let entries: Vec<_> = selection.files.iter().collect();
    if entries.len() < 16 {
        for (name, snapshot) in entries {
            let target = public.join(name);
            let mode = 0o644 | (snapshot.mode & 0o111);
            util::write_new_snapshot(&target, &snapshot.bytes, mode)?;
        }
        return Ok(());
    }

    let workers = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4)
        .clamp(1, 8);
    std::thread::scope(|scope| {
        let mut handles = Vec::new();
        for chunk in entries.chunks(entries.len().div_ceil(workers)) {
            handles.push(scope.spawn(move || {
                for (name, snapshot) in chunk {
                    let target = public.join(name);
                    let mode = 0o644 | (snapshot.mode & 0o111);
                    util::write_new_snapshot(&target, &snapshot.bytes, mode)?;
                }
                Ok::<(), String>(())
            }));
        }
        let mut first_err: Option<String> = None;
        for handle in handles {
            match handle.join() {
                Ok(Ok(())) => {}
                Ok(Err(e)) => {
                    if first_err.is_none() {
                        first_err = Some(e);
                    }
                }
                Err(_) => {
                    if first_err.is_none() {
                        first_err = Some("snapshot worker panicked".to_string());
                    }
                }
            }
        }
        first_err.map_or(Ok(()), Err)
    })
}
