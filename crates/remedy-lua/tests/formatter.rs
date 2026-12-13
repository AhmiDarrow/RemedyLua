//! `remedy_lua::format`: how it indents. (Its bounds and what it keeps inside strings are
//! in `sweep5c_front` and `sweep6_front`.)

fn fmt(src: &str, name: &str) -> String {
    remedy_lua::format(src, name).unwrap()
}

/// Two blocks opened on one line indented the lines after it two levels, and the line
/// closing both (`end)`) stayed one level in: every `pcall(function()`, callback and
/// `setmetatable({}, {` came out that way. A line's open blocks now indent once.
#[test]
fn blocks_opened_on_one_line_indent_once() {
    let cases = [
        ("pcall(function()\nprint(1)\nend)\n", "pcall(function()\n    print(1)\nend)\n"),
        (
            "table.sort(t, function(a, b)\nreturn a < b\nend)\n",
            "table.sort(t, function(a, b)\n    return a < b\nend)\n",
        ),
        ("f(function()\nx()\nend, 2)\n", "f(function()\n    x()\nend, 2)\n"),
        (
            "local t = setmetatable({}, {\n__index = function(t, k)\nreturn k\nend,\n})\n",
            "local t = setmetatable({}, {\n    __index = function(t, k)\n        return k\n    end,\n})\n",
        ),
        ("local t = setmetatable({\na = 1,\n}, mt)\n", "local t = setmetatable({\n    a = 1,\n}, mt)\n"),
        (
            "if ok(function() return 1 end) then\n-- c\nx()\nelseif y then\nz()\nelse\nw()\nend\n",
            "if ok(function() return 1 end) then\n    -- c\n    x()\nelseif y then\n    z()\nelse\n    w()\nend\n",
        ),
        ("foo(bar(\nx\n), y)\n", "foo(bar(\n    x\n), y)\n"),
    ];
    for (src, want) in cases {
        assert_eq!(fmt(src, "t.lua"), want, "{src:?}");
        // Formatting is idempotent.
        assert_eq!(fmt(want, "t.lua"), want, "{want:?}");
    }
}

/// In `.rlua`, the type `function` (`local f: function = print`) counted as a block that
/// never closed: every line after it was indented one more level.
#[test]
fn rlua_function_type_opens_no_block() {
    let src = "local f: function = print\nlocal g: ((function, number) -> function)? = nil\ntype F = function\n\
               local t: {function} = {}\nlocal function h(cb: function): function\nreturn cb\nend\nprint(f)\n";
    let want = "local f: function = print\nlocal g: ((function, number) -> function)? = nil\ntype F = function\n\
                local t: {function} = {}\nlocal function h(cb: function): function\n    return cb\nend\nprint(f)\n";
    assert_eq!(fmt(src, "t.rlua"), want);
    let d = remedy_lua::check(want.as_bytes(), "t.rlua");
    assert!(d.is_empty(), "{d:?}");
    // Functions in the same places are blocks.
    assert_eq!(
        fmt("local f: any = function()\nreturn 1\nend\ng(1, function()\nend)\n", "t.rlua"),
        "local f: any = function()\n    return 1\nend\ng(1, function()\nend)\n"
    );
}
