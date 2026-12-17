-- The plugin's test cases. Each runs in a Neovim of its own, started by
-- tests/nvim_plugin.rs, which says what each expects of the sandbox.

local H = require("helpers")

local cases = {}

-- setup() starts one server for every query-language buffer and none for
-- other files, and the plugin knows every extension the server does.
function cases.attach()
  require("gridpnt").setup({ cmd = { H.bin } })

  local known = vim.split(assert(vim.env.GRIDPNT_TEST_EXTENSIONS), ",")
  local plugin = vim.tbl_keys(require("gridpnt.filetypes").extensions)
  table.sort(known)
  table.sort(plugin)
  H.equal(plugin, known, "the extensions the plugin starts the server for")

  local first
  for _, extension in ipairs(known) do
    local server = H.served(H.edit("query." .. extension, { "" }))
    first = first or server
    H.equal(server.id, first.id, "the server for ." .. extension)
  end

  local notes = H.edit("notes.txt", { "SELECT 1" })
  vim.wait(200)
  H.equal(H.server(notes), nil, "a server for a text file")
  vim.cmd("GridpntSend")
  H.message("no gridpnt language server for this buffer")

  for _, command in ipairs({ "GridpntSend", "GridpntConnection", "GridpntDialect", "GridpntFind", "GridpntOpen" }) do
    H.equal(vim.fn.exists(":" .. command), 2, ":" .. command)
  end
  H.equal(vim.fn.maparg("<localleader>r", "n"), "", "a key nobody asked for")
end

-- The help file builds into tags, and every command and section the plugin
-- promises has one.
function cases.help()
  local doc = H.dir .. "/help/doc"
  vim.fn.mkdir(doc, "p")
  local source = vim.api.nvim_get_runtime_file("doc/gridpnt.txt", false)[1]
  vim.fn.writefile(vim.fn.readfile(source), doc .. "/gridpnt.txt")
  -- :helptags lists the folder by expanding `doc/**`, which on Windows
  -- reads a `~` anywhere in the path as a wildcard; tests/nvim_plugin.rs
  -- keeps the sandbox where there is none.
  vim.cmd.helptags(vim.fn.fnameescape(doc))
  vim.opt.runtimepath:prepend(H.dir .. "/help")
  for _, tag in ipairs({
    "gridpnt",
    "gridpnt-install",
    "gridpnt-setup",
    "gridpnt-options",
    "gridpnt-send",
    "gridpnt-pane",
    "gridpnt-choose",
    "gridpnt-find",
    "gridpnt-keys",
    "gridpnt-lua",
    ":GridpntSend",
    ":GridpntConnection",
    ":GridpntDialect",
    ":GridpntFind",
    ":GridpntOpen",
  }) do
    vim.cmd.help(tag)
  end
end

-- :GridpntSend sends the statement under the cursor, the lines of a range,
-- or with the key in visual mode the selection, to the gridpnt showing the
-- buffer's connection. tests/nvim_plugin.rs puts a stand-in pane there for
-- `work` and checks what reaches it: never the directive, never the write.
function cases.run()
  require("gridpnt").setup({ cmd = { H.bin }, keymaps = true })
  local code = H.edit("run.sql", {
    "-- gridpnt: connection=work",
    "SELECT 1;",
    "",
    "SELECT 2",
    "FROM t;",
    "DROP TABLE t;",
  })
  H.served(code)
  H.truthy(vim.fn.maparg("<localleader>r", "x") ~= "", "the run key in visual mode")

  vim.api.nvim_win_set_cursor(0, { 4, 3 })
  vim.cmd("GridpntSend")
  H.message("gridpnt: sent")

  -- A range sends its lines.
  vim.cmd("2GridpntSend")
  H.message("gridpnt: sent")

  -- `run` is kept for executing (IFACE-008): the old names are gone, and
  -- the Lua function is send().
  H.equal(vim.fn.exists(":GridpntRun"), 0, ":GridpntRun")
  H.equal(require("gridpnt").run, nil, "require('gridpnt').run")
  require("gridpnt").send({ lines = { 4, 5 } })
  H.message("gridpnt: sent")

  vim.api.nvim_win_set_cursor(0, { 2, 0 })
  H.keys("v7l<localleader>r")
  H.message("gridpnt: sent")
  H.equal(vim.fn.mode(), "n", "the mode after running a selection")

  -- The pane's own check refuses a write, and the editor hears why.
  vim.api.nvim_win_set_cursor(0, { 6, 0 })
  vim.cmd("GridpntSend")
  H.message("refused (read-only)")
end

--- What a pane the plugin opened shows, and how its gridpnt stands, as
--- lines for the report of a wait that timed out.
local function describe(pane)
  local lines = { "pane for " .. pane.connection .. ":" }
  local function add(text)
    table.insert(lines, "  " .. text)
  end
  if not pane.job then
    add("gridpnt did not start")
    return lines
  end
  local waited = vim.fn.jobwait({ pane.job }, 0)[1]
  local state
  if pane.exited then
    state = "exited with status " .. tostring(pane.code)
  elseif waited == -1 then
    state = "running"
  elseif waited >= 0 then
    state = "exited with status " .. waited .. ", which the plugin has not heard yet"
  else
    state = "unknown to Neovim (jobwait answers " .. waited .. ")"
  end
  add(("job %d, %s"):format(pane.job, state))
  add("command: " .. vim.inspect(pane.cmd))
  -- Neovim forgets a job's arguments once its buffer is gone.
  local argv = vim.api.nvim_get_chan_info(pane.job).argv
  if argv then
    add("as Neovim ran it: " .. vim.inspect(argv))
  end
  add("in: " .. tostring(pane.cwd))
  if not vim.api.nvim_buf_is_valid(pane.buf) then
    add("its buffer is gone")
    return lines
  end
  -- A terminal's buffer ends in blank lines below what has been drawn.
  local shown = H.lines(pane.buf)
  while #shown > 0 and vim.trim(shown[#shown]) == "" do
    table.remove(shown)
  end
  add(("its buffer (%d lines, then only blank ones):"):format(#shown))
  for _, line in ipairs(shown) do
    add("| " .. line)
  end
  return lines
end

--- Keep every pane the plugin opens, and describe them all when a wait
--- times out.
local function describe_panes_on_timeout()
  local pane = require("gridpnt.pane")
  local opened = {}
  local open = pane.open
  pane.open = function(connection)
    local started = open(connection)
    table.insert(opened, started or { connection = connection })
    return started
  end
  H.on_timeout(function()
    if #opened == 0 then
      return { "no pane opened yet" }
    end
    local lines = {}
    for _, each in ipairs(opened) do
      vim.list_extend(lines, describe(each))
    end
    return lines
  end)
end

-- With no gridpnt running, :GridpntSend offers to open one in a terminal
-- window and sends the statement there once it listens. This is the real
-- gridpnt, on the sandbox's SQLite connection `shop`.
function cases.pane()
  describe_panes_on_timeout()
  require("gridpnt").setup({ cmd = { H.bin } })
  local code = H.edit("pane.sql", { "-- gridpnt: connection=shop", "SELECT name FROM people WHERE id = 1" })
  H.served(code)
  local editing = vim.api.nvim_get_current_win()
  local function back()
    vim.api.nvim_set_current_win(editing)
    vim.cmd("stopinsert")
  end
  vim.api.nvim_win_set_cursor(editing, { 2, 0 })

  H.answer("Open gridpnt shop")
  vim.cmd("GridpntSend")
  H.message("gridpnt: sent", 40000)
  H.equal(H.asked[1].prompt, "No gridpnt is running for shop", "the offer")
  local float = vim.api.nvim_get_current_win()
  H.truthy(vim.api.nvim_win_get_config(float).relative ~= "", "gridpnt opens in a float")
  local term = vim.api.nvim_win_get_buf(float)
  H.equal(vim.bo[term].buftype, "terminal", "the float's buffer type")
  H.wait("the result in gridpnt's grid", function()
    return H.holds(term, "Ada")
  end, 20000)

  -- Closing the window leaves gridpnt running, and the next statement
  -- brings it back.
  vim.api.nvim_win_close(float, true)
  back()
  vim.cmd("GridpntSend")
  H.message("gridpnt: sent")
  H.truthy(#vim.fn.win_findbuf(term) > 0, "gridpnt shown again")

  -- :GridpntOpen goes to it.
  back()
  vim.cmd("GridpntOpen")
  H.wait("gridpnt's window to be the current one", function()
    return vim.api.nvim_get_current_buf() == term
  end)

  -- A buffer with no connection runs in the one gridpnt there is.
  back()
  local plain = H.edit("plain.sql", { "SELECT 2" })
  H.served(plain)
  vim.cmd("GridpntSend")
  H.message("gridpnt: sent")

  -- q quits gridpnt, and its window goes with it.
  vim.api.nvim_chan_send(vim.bo[term].channel, "q")
  H.wait("gridpnt to quit", function()
    return not vim.api.nvim_buf_is_valid(term)
  end)

  -- With nothing running and no connection, the plugin asks which
  -- connection to open, and the buffer uses it from then on.
  back()
  vim.api.nvim_win_set_buf(editing, plain)
  H.answer("shop")
  vim.cmd("GridpntSend")
  H.message("gridpnt: sent", 40000)
  H.equal(H.asked[#H.asked].prompt, "No gridpnt is running. Open one for", "the question")
  local listed = H.command(plain, "gridpnt.useConnection", { vim.uri_from_bufnr(plain) })
  H.equal(listed.current, "shop", "the buffer's connection")
  local again = vim.api.nvim_get_current_buf()
  vim.api.nvim_chan_send(vim.bo[again].channel, "q")
  H.wait("gridpnt to quit again", function()
    return not vim.api.nvim_buf_is_valid(again)
  end)

  -- A gridpnt that cannot open its connection stops, and its window, a
  -- split this time, stays to show why.
  require("gridpnt").setup({ cmd = { H.bin }, pane = "split" })
  back()
  local broken = H.edit("broken.sql", { "-- gridpnt: connection=broken", "SELECT 1" })
  H.served(broken)
  vim.api.nvim_win_set_cursor(0, { 2, 0 })
  H.answer("Open gridpnt broken")
  vim.cmd("GridpntSend")
  H.message("stopped before it took the statement", 20000)
  local split = vim.api.nvim_get_current_win()
  H.equal(vim.api.nvim_win_get_config(split).relative, "", "gridpnt opens in a split")
  H.equal(vim.bo[vim.api.nvim_win_get_buf(split)].buftype, "terminal", "the split's buffer type")
end

-- :GridpntConnection and :GridpntDialect choose from the server's lists,
-- and write the choice into the directive when asked to.
function cases.choose()
  require("gridpnt").setup({ cmd = { H.bin } })
  local code = H.edit("choose.sql", { "SELECT 1" })
  H.served(code)
  local function first_line()
    return H.lines(code)[1]
  end

  H.answer("work")
  H.answer("Also write")
  vim.cmd("GridpntConnection")
  H.wait("the directive", function()
    return first_line() == "-- gridpnt: connection=work"
  end)
  H.equal(H.asked[1], { prompt = "Connection for this buffer", items = { "work", "shop", "broken" } }, "the list")
  H.equal(H.asked[2].prompt, "Using work", "the offer")
  local lenses = H.request(code, "textDocument/codeLens", { textDocument = { uri = vim.uri_from_bufnr(code) } })
  H.equal(lenses[1].command.title, "▶ Run on work", "the Run lens")

  -- The list marks what is in use; a choice kept for the session only
  -- leaves the first line alone.
  local function dialect()
    return H.command(code, "gridpnt.useDialect", { vim.uri_from_bufnr(code) }).current
  end
  H.answer("DuckDB")
  H.answer("this session only")
  vim.cmd("GridpntDialect")
  H.eventually("the dialect", function()
    return dialect() == "duckdb"
  end)
  H.truthy(vim.tbl_contains(H.asked[3].items, "PostgreSQL (postgres) (in use)"), "the dialect in use is marked")
  H.wait("the offer to be answered", function()
    return #H.asked == 4
  end)
  H.equal(first_line(), "-- gridpnt: connection=work", "the directive after a session choice")

  -- With !, a choice by name is written straight away; without, never.
  vim.cmd("GridpntDialect! duckdb")
  H.wait("the dialect written", function()
    return first_line() == "-- gridpnt: connection=work dialect=duckdb"
  end)
  vim.cmd("GridpntDialect postgres")
  H.eventually("postgres", function()
    return dialect() == "postgres"
  end)
  H.equal(first_line(), "-- gridpnt: connection=work dialect=duckdb", "the directive after a choice by name")

  vim.cmd("GridpntConnection nope")
  H.message("no connection is called `nope`")

  H.equal(vim.fn.getcompletion("GridpntConnection w", "cmdline"), { "work" }, "connections completed")
  H.truthy(vim.tbl_contains(vim.fn.getcompletion("GridpntDialect post", "cmdline"), "postgres"), "dialects completed")
end

-- :GridpntFind searches every connection's cached catalog, then inserts the
-- name of what was picked or shows its card; a catalog location opened
-- from the server's workspace symbols shows the card too.
function cases.find()
  require("gridpnt").setup({ cmd = { H.bin } })
  local code = H.edit("find.sql", { "SELECT * FROM " })
  H.served(code)
  vim.api.nvim_win_set_cursor(0, { 1, 13 })

  H.answer("orders  table")
  H.answer("Insert")
  vim.cmd("GridpntFind orders")
  H.wait("the name", function()
    return H.lines(code)[1] == "SELECT * FROM main.sales.orders"
  end)
  H.equal(H.asked[1].items, { "orders  table  work: main.sales" }, "what was found")

  -- With no query given, the plugin asks for one.
  local asked = #H.asked
  H.answer("total")
  H.answer("total  column")
  H.answer("Show details")
  vim.cmd("GridpntFind")
  local card
  H.wait("the card in a float", function()
    for _, win in ipairs(vim.api.nvim_list_wins()) do
      local buf = vim.api.nvim_win_get_buf(win)
      if vim.api.nvim_win_get_config(win).relative ~= "" and H.holds(buf, "decimal(10,2)") then
        card = buf
        return true
      end
    end
    return false
  end)
  H.equal(H.asked[asked + 1].prompt, "Find in the catalog: ", "the question")
  H.truthy(H.holds(card, "main.sales.orders"), "the card names the table")

  vim.cmd.edit("gridpnt://catalog/work/main/sales/orders")
  local opened = vim.api.nvim_get_current_buf()
  H.wait("the card in the buffer", function()
    return H.holds(opened, "order_id")
  end)
  H.truthy(H.holds(opened, "**table** `main.sales.orders`"), "the buffer's card")
  H.equal(vim.bo[opened].filetype, "markdown", "the card's filetype")

  vim.cmd("GridpntFind zzz_nothing")
  H.message("nothing in the cached catalogs matches")
end

-- The plugin leaves completion, formatting, tags and hover to the language
-- server (EDIT-011): a buffer it serves has the same options and keys as a
-- buffer of the same filetype that a language server the plugin does not
-- know is attached to, save the plugin's own documented keys, and it
-- replaces no handler, global or its client's own.
function cases.hands_off()
  local OPTIONS = { "omnifunc", "completefunc", "formatexpr", "formatprg", "tagfunc", "keywordprg" }
  local function options(bufnr)
    local found = {}
    for _, option in ipairs(OPTIONS) do
      found[option] = vim.api.nvim_get_option_value(option, { buf = bufnr })
    end
    return found
  end
  local function buffer_maps(bufnr, skip_own)
    local found = {}
    for _, mode in ipairs({ "n", "x", "i", "o" }) do
      for _, map in ipairs(vim.api.nvim_buf_get_keymap(bufnr, mode)) do
        local own = map.desc and vim.startswith(map.desc, "gridpnt: ")
        if not (skip_own and own) then
          table.insert(found, mode .. " " .. map.lhs .. " " .. tostring(map.desc))
        end
      end
    end
    table.sort(found)
    return found
  end

  -- First, before setup(): the same server under another name, on a
  -- buffer of the same filetype. What Neovim and its filetype plugin do
  -- when any language server attaches.
  local plain = H.edit("plain.sql", { "SELECT 1;" })
  vim.lsp.start({ name = "plain", cmd = { H.bin, "lsp" } }, { bufnr = plain })
  H.wait("the other server", function()
    return #vim.lsp.get_clients({ bufnr = plain, name = "plain" }) == 1
  end)
  local expected_options, expected_maps = options(plain), buffer_maps(plain, false)
  -- The other server may run on; the plugin's never reuses it.
  vim.cmd.bwipeout(plain)

  local handlers = {}
  for method, handler in pairs(vim.lsp.handlers) do
    handlers[method] = handler
  end

  require("gridpnt").setup({ cmd = { H.bin }, keymaps = true })
  local served = H.edit("served.sql", { "SELECT 1;" })
  local server = H.served(served)
  local keys = require("gridpnt.commands").default_keys
  H.wait("the plugin's keys", function()
    return vim.fn.maparg(keys.send, "n") ~= ""
  end)

  H.equal(options(served), expected_options, "the buffer's completion, format, tag and hover options")
  H.equal(buffer_maps(served, true), expected_maps, "the buffer's keys besides the plugin's own")
  local wanted = {}
  for _, lhs in pairs(keys) do
    wanted[vim.keycode(lhs)] = true
  end
  for _, mode in ipairs({ "n", "x", "i", "o" }) do
    for _, map in ipairs(vim.api.nvim_buf_get_keymap(served, mode)) do
      if map.desc and vim.startswith(map.desc, "gridpnt: ") then
        H.truthy(wanted[vim.keycode(map.lhs)], "the plugin maps only its documented keys, not " .. map.lhs)
      end
    end
  end

  local methods = {}
  for method in pairs(handlers) do
    methods[method] = true
  end
  for method in pairs(vim.lsp.handlers) do
    methods[method] = true
  end
  for method in pairs(methods) do
    H.truthy(vim.lsp.handlers[method] == handlers[method], "the global handler for " .. method)
  end
  H.equal(vim.tbl_count(server.config.handlers or {}), 0, "handlers in the plugin's client's config")
  H.equal(vim.tbl_count(server.handlers or {}), 0, "handlers on the plugin's client")
end

return cases
