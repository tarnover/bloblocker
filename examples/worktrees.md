# Compare work across branches

**The moment:** two workers have proposed a faster implementation. A reviewer
needs their results and exact commits before choosing what to merge.

## Try it yourself

First [install Blob and connect your agents](README.md#before-you-begin).
From the [cloned repository](README.md#prepare-the-sample-app):

```sh
python3 examples/demos.py prepare worktrees --directory ../blob-worktree-demo
```

On Windows, replace `python3` with `py -3`.
This creates `app`, `candidate-a` and `candidate-b` as a repository and two linked
worktrees, with existing proposals to review.

Open one connected agent in each candidate worktree. Give both this prompt:

```text
Follow this worktree's DEMO.md. Test and review the proposal without changing
it. Save the results and exact commit in Blob, then checkpoint the review.
```

When both finish, open a fresh reviewer in `../blob-worktree-demo/app`:

```text
Follow DEMO.md. Resume both reviews from Blob and read their pinned evidence.
Check correctness before performance, verify the saved commits, merge the
passing proposal locally with Git, and test the integrated result.
```

## What success looks like

The reviewer rejects candidate A, which mishandles duplicate records, and merges
candidate B. All seven tests pass after integration, with the decision saved in
Blob. Both proposals reduce logical row visits from 125,250 to 1,001; these are
operation counts for this fixture, **not latency or Blob performance claims**.

Each worker uses a separate task ID and artifact. You start and coordinate the
sessions; Blob stores their handoffs. [Symbiont](../spec/SYMBIONT.md) can provide
the orchestration and policy layer for a governed version of this workflow.

[Next: hand over an incident](incident.md) · [All demos](README.md)
