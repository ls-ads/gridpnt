-- What the test cases share: the sandbox tests/nvim_plugin.rs prepares,
-- waiting on Neovim's event loop, and scripted answers for vim.ui.
--
-- The sandbox comes through the environment:
--
--   GRIDPNT_BIN              the gridpnt that cargo built
--   GRIDPNT_TEST_DIR         a directory for the files a case edits
--   GRIDPNT_TEST_EXTENSIONS  the extensions the server reads a language from
--
-- and XDG_* (APPDATA and LOCALAPPDATA on Windows), which point gridpnt at
-- the sandbox's connections.ini (work, shop and broken), its catalog cache
-- for work, and the place where running gridpnt announce themselves.

local H = {}

H.bin = assert(vim.env.GRIDPNT_BIN, "GRIDPNT_BIN names the gridpnt to test")
H.dir = assert(vim.env.GRIDPNT_TEST_DIR, "GRIDPNT_TEST_DIR names a directory for files")

-- Files get Unix line ends on every system, so the text the server sees,
-- and a stand-in pane receives, is the same everywhere.
vim.o.fileformats = "unix"

-- Problems noticed inside callbacks, where an error would not stop the case.
local problems = {}

-- Windows starts programs more slowly, and a terminal window's output
-- reaches Neovim there through one more program (ConPTY's), so waits last
-- twice as long. A longer wait only delays a failure; it never hides one.
local PATIENCE = vim.fn.has("win32") == 1 and 2 or 1

-- What a case asked to have described when a wait times out.
local describers = {}

--- When a wait times out, first write the lines `describe()` answers to
--- standard error, which tests/nvim_plugin.rs shows with the failure.
function H.on_timeout(describe)
  table.insert(describers, describe)
end

--- Say on standard error what timed out, and what the case can see.
local function report_timeout(what)
  local lines = { "timed out waiting for " .. what .. "; what the case sees:" }
  for _, describe in ipairs(describers) do
    local described, more = pcall(describe)
    if described then
      vim.list_extend(lines, more)
    else
      table.insert(lines, "(could not describe it: " .. tostring(more) .. ")")
    end
  end
  io.stderr:write(table.concat(lines, "\n"), "\n")
end

--- Wait until `condition()` holds; fail, naming `what`, if it does not
--- within `ms` milliseconds.
function H.wait(what, condition, ms)
  local held = vim.wait((ms or 10000) * PATIENCE, function()
    return #problems > 0 or condition()
  end, 20)
  if #problems > 0 then
    error(table.concat(problems, "\n"), 2)
  end
  if not held then
    report_timeout(what)
    error("timed out waiting for " .. what, 2)
  end
end

--- The same for a `check` that itself waits on the server, such as one
--- that sends a request: it is tried again between waits, not inside one.
function H.eventually(what, check, ms)
  local deadline = vim.uv.now() + (ms or 10000) * PATIENCE
  while not check() do
    if vim.uv.now() > deadline then
      report_timeout(what)
      error("timed out waiting for " .. what, 2)
    end
    vim.wait(50)
  end
end

function H.equal(actual, expected, what)
  if not vim.deep_equal(actual, expected) then
    error(("%s: expected %s, got %s"):format(what, vim.inspect(expected), vim.inspect(actual)), 2)
  end
end

function H.truthy(value, what)
  if not value then
    error(what, 2)
  end
end

-- Every message the plugin gives through vim.notify, also written to
-- standard error, where tests/nvim_plugin.rs reads them (and Neovim's
-- warnings about deprecated functions, which the plugin must not use).
H.messages = {}
vim.notify = function(message, level)
  table.insert(H.messages, message)
  io.stderr:write(("notify (%s): %s\n"):format(tostring(level), message))
end

--- Wait for a message holding `text`, and forget it and those before it.
function H.message(text, ms)
  H.wait("a message with " .. vim.inspect(text), function()
    for at, message in ipairs(H.messages) do
      if message:find(text, 1, true) then
        for _ = 1, at do
          table.remove(H.messages, 1)
        end
        return true
      end
    end
    return false
  end, ms)
end

-- vim.ui.select and vim.ui.input take their answers from a queue the case
-- fills beforehand, and keep what they were asked in H.asked.
H.asked = {}
local answers = {}

--- Answer the next question: vim.ui.select picks the first item whose
--- label holds `text`; vim.ui.input types `text`.
function H.answer(text)
  table.insert(answers, text)
end

vim.ui.select = function(items, opts, on_choice)
  local labels = {}
  for at, item in ipairs(items) do
    labels[at] = opts.format_item and opts.format_item(item) or tostring(item)
  end
  table.insert(H.asked, { prompt = opts.prompt, items = labels })
  local wanted = table.remove(answers, 1)
  if not wanted then
    table.insert(problems, "nothing to answer " .. vim.inspect(opts.prompt) .. " with")
    return
  end
  for at, label in ipairs(labels) do
    if label:find(wanted, 1, true) then
      vim.schedule(function()
        on_choice(items[at], at)
      end)
      return
    end
  end
  table.insert(problems, ("no item of %s holds %q: %s"):format(vim.inspect(opts.prompt), wanted, vim.inspect(labels)))
end

vim.ui.input = function(opts, on_confirm)
  table.insert(H.asked, { prompt = opts.prompt })
  local typed = table.remove(answers, 1)
  vim.schedule(function()
    on_confirm(typed)
  end)
end

--- Write `lines` to the file `name` in the sandbox and edit it.
function H.edit(name, lines)
  local path = H.dir .. "/" .. name
  vim.fn.writefile(lines, path)
  vim.cmd.edit(vim.fn.fnameescape(path))
  return vim.api.nvim_get_current_buf()
end

--- The gridpnt language server serving `bufnr`, or nil.
function H.server(bufnr)
  return vim.lsp.get_clients({ bufnr = bufnr, name = "gridpnt" })[1]
end

--- Wait until the server serves `bufnr`; answers the server.
function H.served(bufnr)
  H.wait("gridpnt to serve " .. vim.api.nvim_buf_get_name(bufnr), function()
    return H.server(bufnr) ~= nil
  end)
  return H.server(bufnr)
end

--- Ask `bufnr`'s server and wait for its answer.
function H.request(bufnr, method, params)
  local replies, failure = vim.lsp.buf_request_sync(bufnr, method, params, 10000 * PATIENCE)
  for _, reply in pairs(replies or {}) do
    if reply.err then
      error(method .. ": " .. reply.err.message, 2)
    end
    return reply.result
  end
  if failure == "timeout" then
    report_timeout("an answer to " .. method)
  end
  error(method .. ": no answer", 2)
end

--- Run one of the server's commands for `bufnr` and wait for its answer.
function H.command(bufnr, command, arguments)
  return H.request(bufnr, "workspace/executeCommand", { command = command, arguments = arguments })
end

--- Type `keys`, mappings included, as if at the keyboard.
function H.keys(keys)
  vim.api.nvim_feedkeys(vim.keycode(keys), "mx", false)
end

--- The lines of `bufnr`, and whether any holds `text`.
function H.lines(bufnr)
  return vim.api.nvim_buf_get_lines(bufnr, 0, -1, false)
end

function H.holds(bufnr, text)
  for _, line in ipairs(H.lines(bufnr)) do
    if line:find(text, 1, true) then
      return true
    end
  end
  return false
end

--- End a case: fail if a callback found a problem or an answer was left.
function H.finish()
  if #problems > 0 then
    error(table.concat(problems, "\n"))
  end
  if #answers > 0 then
    error("answers nothing asked for: " .. vim.inspect(answers))
  end
end

return H
