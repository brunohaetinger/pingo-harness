# Shared setup for bench scripts.
BENCH_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
REPO_DIR="$(cd "$BENCH_DIR/.." && pwd)"
set -a
[ -f "$REPO_DIR/.env" ] && . "$REPO_DIR/.env"
# BENCH_CONFIG selects another config file (e.g. one per model under test).
CFG="${BENCH_CONFIG:-$BENCH_DIR/config.env}"
if [ -f "$CFG" ]; then . "$CFG"; else . "$BENCH_DIR/config.env.example"; fi
set +a
export OPENROUTER_API_KEY="${OPENROUTER_API_KEY:-${OPEN_ROUTER_KEY:-}}"
# Workspaces live outside the repo so agents can't see this repo or its git history.
export BENCH_WORK="${BENCH_WORK:-/tmp/acos-bench}"
export ACOS_BIN="${ACOS_BIN:-$REPO_DIR/target/release/acos}"

export LC_NUMERIC=C

now_ms() { date +%s%3N; }
