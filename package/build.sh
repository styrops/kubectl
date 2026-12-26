#!/bin/sh
# Makes a signed package that `cellsh install` takes. Makes the key too if
# there is none.
# usage: package/build.sh CELLSH KEYFILE VERSION OUTPUT
set -eu
[ $# -eq 4 ] || { sed -n 's/^# usage/usage/p' "$0" >&2; exit 2; }
cellsh=$1 key=$2 version=$3 output=$4
source=$(dirname "$0")

folder=$(mktemp -d)
trap 'rm -rf "$folder"' EXIT
new=$folder/new
mkdir -p "$new/bin" "$new/rules" "$(dirname "$output")"
cp "$source/bank.yaml" "$source/index.md" "$new"
cp "$source/kubectl.rules" "$new/rules"
cp "$source/../target/wasm32-wasip1/release/kubectl.wasm" "$new/bin/kubectl"
# A bank has no files marked as executable. cellsh looks at what is in them.
chmod -x "$new/bin/kubectl"

if [ -e "$output" ]; then
    # A release never changes, so another program needs another version.
    "$cellsh" bank open "$output" "$folder/old" > "$folder/log"
    if ! diff -r "$folder/old/bin" "$new/bin" > "$folder/log"; then
        echo "$output holds an older kubectl. Give a new version, as in: make package VERSION=1.0.0" >&2
        exit 1
    fi
    echo "$output is up to date"
else
    if [ ! -e "$key" ]; then
        (umask 077 && mkdir -p "$(dirname "$key")")
        "$cellsh" bank new-key "$key" > "$folder/log"
        echo "Made a new key: $key"
        echo "Keep it safe. Whoever has it can publish as you."
    fi
    git -C "$new" init -q
    git -C "$new" add --force .
    git -C "$new" -c user.name=kubectl -c user.email=kubectl@localhost -c commit.gpgsign=false \
        commit -q --no-verify -m "kubectl $version"
    "$cellsh" bank export "$new" "$output" --version "$version" --key "$key" > "$folder/log"
    echo "Made $output"
fi
publisher=$("$cellsh" bank show "$output" | sed -n 's/^publisher *//p')
printf '\nInstall it with:\n\n    cellsh install NAME %s --publisher %s\n' "$output" "$publisher"
