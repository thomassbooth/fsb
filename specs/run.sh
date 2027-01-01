#!/bin/sh
# Checks the model with each .cfg, which says in its first line what has to come of it.
# Needs Docker, and downloads the model checker once.
set -eu
cd "$(dirname "$0")"
jar=${TLA2TOOLS_JAR:-${XDG_CACHE_HOME:-$HOME/.cache}/tlaplus/tla2tools.jar}
[ -f "$jar" ] || {
    mkdir -p "$(dirname "$jar")"
    curl -fsSL -o "$jar" https://github.com/tlaplus/tlaplus/releases/latest/download/tla2tools.jar
}
docker run --rm --cpus 4 -v "$PWD:/specs:ro" -v "$jar:/tla.jar:ro" eclipse-temurin:21-jre sh -c '
    failed=0
    for cfg in /specs/*.cfg; do
        name=$(basename "$cfg" .cfg)
        want=$(sed -n "1s/^.* Expect: //p" "$cfg")
        java -XX:+UseParallelGC -cp /tla.jar tlc2.TLC -workers auto -metadir "/tmp/$name" \
            -noGenerateSpecTE -config "$cfg" /specs/Keeper.tla >/tmp/log 2>&1 || true
        got=$(sed -n "s/^Error: Invariant \(.*\) is violated.*/breaks \1/p" /tmp/log | head -n 1)
        grep -q "No error has been found" /tmp/log && got=holds
        states=$(sed -n "s/.* \([0-9,]* distinct states\).*/\1/p" /tmp/log | tail -n 1)
        if [ "$got" = "$want" ]; then
            echo "ok    $name $got, $states"
        else
            echo "FAIL  $name ${got:-fails}, but expected: $want"
            tail -n 60 /tmp/log
            failed=1
        fi
    done
    exit $failed'
