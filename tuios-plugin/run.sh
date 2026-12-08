#!/bin/sh
# Starts `sirens agents`. A plugin process has a minimal PATH, so look for the binary.
here=$(cd "$(dirname "$0")" && pwd)

# A plugin pane gets TUIOS_PLUGIN_SESSION. sirens reads TUIOS_SESSION to decide whether a jump
# also has to switch the screen to another session.
export TUIOS_SESSION="${TUIOS_SESSION:-$TUIOS_PLUGIN_SESSION}"

# The checkout may have been copied elsewhere by an install, so also try the usual place.
for bin in "$SIRENS_BIN" "$here/../target/release/sirens" "$HOME/sirens/target/release/sirens" "$(command -v sirens 2>/dev/null)"; do
  if [ -n "$bin" ] && [ -x "$bin" ]; then
    exec "$bin" agents "$@"
  fi
done

echo "sirens is not built. Run: cargo build --release   (in $here/..)"
printf '[enter to close] '
read _
exit 1
