//! The Harbor agent that runs `lg run` in a task container.
//!
//! Harbor loads an agent as a Python class, and it has no other plug for a
//! binary of our own. The class is the smallest one that works: it uploads
//! `lg` and the task, runs one command, and reads the trajectory. xtask
//! writes it into the jobs folder at each run, so the repository keeps no
//! Python file and the class always fits this command.
//!
//! The effort is `--ak effort=high`. Harbor refuses the name
//! `reasoning_effort` from an agent that does not declare it, and the
//! Freehand agent does not. An unknown name passes, and Freehand runs at
//! `high` by default.

use std::path::{Path, PathBuf};

use smop::prelude::*;

/// The import path of the class, as `harbor run --agent` takes it.
pub const IMPORT_PATH: &str = "littleguy_harbor:Littleguy";

/// The file of the class.
const FILE: &str = "littleguy_harbor.py";

/// The class. A start that fails raises, so Harbor counts a broken trial
/// and not a failed task. A task that `lg` starts and does not finish goes
/// to the verifier as it is.
const SOURCE: &str = r#""""Written by `cargo xtask harness-ablation`. Do not edit."""
import json
import os
import shlex
import tempfile
from pathlib import Path

from harbor.agents.base import BaseAgent

HOME = "/installed-agent"
LOGS = "/logs/agent"
COULD_NOT_START = 2
# The names of `lg --model` that differ from the names of Harbor.
PROVIDERS = {"anthropic": "claude"}


class Littleguy(BaseAgent):
    def __init__(self, logs_dir, model_name=None, logger=None, mcp_servers=None,
                 skills_dir=None, *, extra_env=None, binary=None, effort=None,
                 api_base=None, timeout_sec=None, load_trajectory=None,
                 environment_logs_dir=None, **_other):
        super().__init__(logs_dir, model_name, logger, mcp_servers, skills_dir,
                         extra_env=extra_env, load_trajectory=load_trajectory,
                         environment_logs_dir=environment_logs_dir)
        self.binary = binary
        self.effort = effort
        self.api_base = api_base
        self.timeout_sec = timeout_sec

    @staticmethod
    def name():
        return "littleguy"

    def version(self):
        return None

    async def setup(self, environment):
        made = await environment.exec(
            f"mkdir -p {HOME} {LOGS} && chmod 777 {HOME} {LOGS}", user="root")
        if made.return_code != 0:
            raise RuntimeError(f"no {HOME}: {made.stderr}")
        await environment.upload_file(Path(self.binary), f"{HOME}/lg")
        ready = await environment.exec(f"chmod 755 {HOME}/lg", user="root")
        ready = await environment.exec(f"{HOME}/lg --version")
        if ready.return_code != 0:
            raise RuntimeError(f"lg does not run in this image: {ready.stdout} {ready.stderr}")

    async def run(self, instruction, environment, context):
        with tempfile.TemporaryDirectory() as folder:
            task = Path(folder) / "task.md"
            task.write_text(instruction, encoding="utf-8")
            task.chmod(0o644)
            await environment.upload_file(task, f"{HOME}/task.md")
        provider, _, model = (self.model_name or "").partition("/")
        command = [f"{HOME}/lg", "run", "--model", PROVIDERS.get(provider, provider), "--model-name", model,
                   "--trajectory", f"{LOGS}/trajectory.json"]
        for flag, value in (("--reasoning", self.effort), ("--base-url", self.api_base),
                            ("--timeout", self.timeout_sec)):
            if value:
                command += [flag, str(value)]
        line = f"{shlex.join(command)} - < {HOME}/task.md > {LOGS}/answer.md 2> {LOGS}/lg.log"
        # Harbor adds the variables of `--ae`, such as the model key, to each
        # `exec` of the agent.
        done = await environment.exec(line, env={"LG_CONFIG_TOML": os.environ["LG_CONFIG_TOML"]})
        if done.return_code == COULD_NOT_START:
            log = await environment.exec(f"tail -c 2000 {LOGS}/lg.log")
            raise RuntimeError(f"lg could not start the task: {log.stdout}")
        read = await environment.exec(f"cat {LOGS}/trajectory.json")
        if read.return_code != 0:
            return
        totals = json.loads(read.stdout).get("final_metrics") or {}
        context.n_input_tokens = totals.get("total_prompt_tokens")
        context.n_cache_tokens = totals.get("total_cached_tokens")
        context.n_output_tokens = totals.get("total_completion_tokens")
        context.cost_usd = totals.get("total_cost_usd")
        context.metadata = {"turn": (totals.get("extra") or {}).get("llm_call_count")}
"#;

/// Writes the class into a folder of its own in `jobs`, and returns that
/// folder for `PYTHONPATH`.
///
/// # Errors
///
/// Fails when the file does not write.
pub fn write(jobs: &Path) -> Result<PathBuf> {
    let folder = jobs.join("harbor-agent");
    fs::create_dir_all(&folder)?;
    fs::write_string(folder.join(FILE), SOURCE)?;
    Ok(folder)
}
