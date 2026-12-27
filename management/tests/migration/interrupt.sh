# shellcheck shell=bash
# Bash reads this before a script when BASH_ENV names it. It kills the script right before its change number KILL_AT.
# The file CHANGE_COUNTER counts them, because a part of the script runs in shells of its own.
kill_before_change() {
    local changes
    case $BASH_COMMAND in
        # Copies to look at, which are only for the run itself.
        *look* | *LOOKS*) return 0 ;;
        cp\ * | mv\ * | rm\ * | rmdir\ * | mkdir\ * | mktemp\ * | chown\ * | chmod\ * | sync\ * | import_devices\ * | printf*state.partial*) ;;
        *=\$\(mktemp* | *=\$\(docker\ create* | docker\ start\ * | docker\ stop\ * | compose\ stop\ * | compose\ up\ * | compose\ create\ *) ;;
        *) return 0 ;;
    esac
    read -r changes <"$CHANGE_COUNTER"
    changes=$((changes + 1))
    echo "$changes" >"$CHANGE_COUNTER"
    [ "$changes" -lt "$KILL_AT" ] || kill -KILL $$ "$BASHPID"
}
set -o functrace
trap kill_before_change DEBUG
