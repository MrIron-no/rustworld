#!/bin/bash
# Posts a signed network config version to hub1 that adds what the presence/acl/set stages need on top of start.sh's run:
# X2's grant scopes channel.burst.ts and channel.register, and [features] opmode = true. Idempotent (does nothing if the
# chain's head already has both). Run after every start.sh. The signing tool is the run's own image (ircd network sign).
set -euo pipefail
export DOCKER_CONTEXT=colima-rekey
D=$HOME/.config/ircu3/irc-up-cs
W=$D/ncfg; mkdir -p $W
T=$(cat $HOME/.config/ircu3/harness-admin-token)
API=http://127.0.0.1:35500
IMG=ircu3:16b9b068-test
curl -sf -H "Authorization: Bearer $T" $API/network-chain > $W/chain.json
python3 - "$D" "$W" <<'PY'
import re,sys
d,w=sys.argv[1:]
s=open(f"{d}/artifacts/irc-up/network.toml").read()
def add(m):
    sc=re.findall(r'"([^"]+)"',m.group(1))
    for x in ("channel.burst.ts","channel.register"):
        if x not in sc: sc.append(x)
    return "scopes = [" + ", ".join(f'"{x}"' for x in sc) + "]"
s=re.sub(r'scopes = \[([^\]]*)\]',add,s,count=1)
if "[features]" not in s:
    s=s.rstrip("\n")+"\n\n[features]\nopmode = true\n"
open(f"{w}/next.toml","w").write(s)
PY
docker run --rm -v $W:/w -v $D/admin.key:/admin.key:ro --entrypoint ircd $IMG network sign --key /admin.key --current /w/chain.json --out /w/next.json /w/next.toml
code=$(curl -s -o $W/post.out -w '%{http_code}' -H "Authorization: Bearer $T" -H 'content-type: application/json' --data-binary @$W/next.json $API/network-config)
echo "POST /network-config -> $code: $(head -c 200 $W/post.out)"
