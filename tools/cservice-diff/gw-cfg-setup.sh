#!/bin/bash
# Makes the GNUWorld config copies the presence stage needs (README.md "Stage 5") in ${1:-~/.cache/cs5diff-gw}: etc-main and
# etc-idle (copies of the run's gnuworld-etc with cservice.conf changed) and override.yml for `docker compose`.
# The run's own files are only read.
set -euo pipefail
G=${1:-$HOME/.cache/cs5diff-gw}
SRC=$HOME/.config/ircu3/irc-up-cs/gnuworld-etc
mkdir -p "$G"
for m in main idle; do
  rm -rf "$G/etc-$m"; cp -R "$SRC" "$G/etc-$m"
  sed -i.bak 's/^update_interval = 180/update_interval = 5/' "$G/etc-$m/cservice.conf"
done
sed -i.bak 's/^cache_interval = 3600/cache_interval = 20/; s/^part_idle_chan = 172800/part_idle_chan = 45/' "$G/etc-idle/cservice.conf"
rm -f "$G"/etc-*/cservice.conf.bak
cat > "$G/override.yml" <<YML
services:
  gnuworld:
    volumes:
      - $G/etc-\${GWCFG:-main}:/gnuworld/etc-template:ro
      - $HOME/.config/ircu3/irc-up-cs/logs:/gnuworld/log
YML
echo "wrote $G"
