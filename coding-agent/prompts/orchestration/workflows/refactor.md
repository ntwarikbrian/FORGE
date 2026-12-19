## Workflow: Safe refactoring

Use py_repl for refactors that touch many files. The key is verifying no breakage at each step.

```python
goal = "Extract auth middleware into its own module"
scope = "src/"

# Phase 1: map the blast radius (parallel)
forge.parallel(
    forge.Thread("usages", f"Find all usages and call sites for: {goal}", tools=["read"]),
    forge.Thread("deps", f"Map dependency graph and imports for: {goal}", tools=["read"]),
    forge.Thread("tests", f"Identify all tests covering: {goal}", tools=["read"]),
)

# Phase 2: plan the refactor (has full map)
plan = forge.thread("plan", f"Design a step-by-step refactoring plan for: {goal}",
                   episodes=["usages", "deps", "tests"], tools=["read"])
forge.document("write", name="refactor_plan", content=str(plan))

# Phase 3: execute in isolated worktree
forge.thread("refactor", f"Execute refactoring per document 'refactor_plan'",
            episodes=["usages", "deps", "plan"], tools=["full"], worktree=True)

# Phase 4: verify nothing broke
result = forge.thread("verify", f"Run full test suite, check imports, verify no regressions",
                     episodes=["tests", "refactor"], tools=["full"])

if result.completed:
    forge.merge("refactor")
else:
    forge.thread("fixup", f"Fix regressions: {result.reason}",
               episodes=["refactor", "verify"], tools=["full"], worktree=True)
    forge.merge("fixup")
```
