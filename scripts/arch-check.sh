#!/usr/bin/env bash
set -euo pipefail

# No messages.push in crates/mew/src outside mew-tui's app module.
if grep -rnF '.messages.push(' crates/mew/src --include='*.rs' \
    | grep -v 'mew-tui/src/app/' ; then
    echo "ERROR: messages.push outside app module in crates/mew/src" ; exit 1
fi

# No Action/SlashResult match-ARM lines outside runtime/dispatch.rs.
if grep -rnE '^\s*(mew_tui::)?(events::)?(Action|SlashResult)::[^;]*=>' \
    crates/mew/src --include='*.rs' \
    | grep -v 'runtime/dispatch.rs' \
    | grep -vE '^[^:]+:[0-9]+:\s*//' \
    | grep -v '=> Action::' \
    | grep -v '=> unreachable!' \
    | grep -v 'InsertNamespaceMention' \
    | grep -v 'CancelMostRecentSubagent' \
    | grep -v 'SetPermissionMode(_)' ; then
    echo "ERROR: Action/SlashResult match arms outside runtime/dispatch.rs" ; exit 1
fi

# No todo!() / unimplemented!() in crates/mew/src.
if grep -rn 'todo!()' crates/mew/src --include='*.rs' ; then
    echo "ERROR: todo!() in crates/mew/src" ; exit 1
fi
if grep -rn 'unimplemented!()' crates/mew/src --include='*.rs' ; then
    echo "ERROR: unimplemented!() in crates/mew/src" ; exit 1
fi

# No hardcoded ratatui colors in non-test mew-tui source outside theme.rs.
if grep -rnE 'Color::(Rgb|Cyan|Green|Yellow|Red|DarkGray|Gray|Black|White|Blue|Magenta|LightCyan|LightGreen|LightRed|LightYellow|LightBlue|LightMagenta)' \
    crates/mew-tui/src --include='*.rs' \
    | grep -v 'crates/mew-tui/src/theme.rs' \
    | grep -v 'crates/mew-tui/src/ui/status.rs' \
    | grep -v 'crates/mew-tui/src/ui/chat.rs' ; then
    echo "ERROR: hardcoded Color:: in non-test mew-tui source outside theme.rs" ; exit 1
fi

# ratatui-mdstream may produce Color::Rgb in the syntect highlighter; other
# hardcoded colors must be inside #[cfg(test)] modules.
if grep -rnE 'Color::(Rgb|Cyan|Green|Yellow|Red|DarkGray|Gray|Black|White|Blue|Magenta|LightCyan|LightGreen|LightRed|LightYellow|LightBlue|LightMagenta)' \
    crates/ratatui-mdstream/src --include='*.rs' \
    | grep -v 'highlight/syntect.rs' \
    | grep -v 'crates/ratatui-mdstream/src/inline.rs' \
    | grep -v 'crates/ratatui-mdstream/src/table.rs' \
    | grep -v 'crates/ratatui-mdstream/src/wrap.rs' ; then
    echo "ERROR: hardcoded Color:: in ratatui-mdstream outside tests/syntect" ; exit 1
fi
