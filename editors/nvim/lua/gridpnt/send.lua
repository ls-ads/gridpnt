-- Sending a statement to the gridpnt for the buffer's connection, which
-- runs it.
--
-- The language server does the work through its gridpnt.send command: it
-- finds the statement at the cursor, or takes the selected text, and hands
-- it to the running gridpnt showing the buffer's connection, whose own
-- read-only check decides and whose grid shows the result. Neither the
-- plugin nor the server runs anything. What the plugin adds is the case
-- the server cannot handle: when no gridpnt is running, it offers to open
-- one in a terminal window and sends the statement there once it listens.

local client = require("gridpnt.client")
local pane = require("gridpnt.pane")

local M = {}

-- A gridpnt just opened listens once it has connected, which for a remote
-- database can take a while. Until then, sending is tried again this often.
local RETRY_MS = 200
local START_TIMEOUT_MS = 30000

--- Where the cursor is, as the server counts characters.
local function cursor(server)
  return vim.lsp.util.make_position_params(0, server.offset_encoding).position
end

--- The position of byte `col` on line `row` (both counted from 0).
local function position(server, bufnr, row, col)
  local encoding = server.offset_encoding
  -- Neovim 0.11 gave vim.str_utfindex an encoding argument, and later
  -- versions deprecate vim.lsp.util.character_offset in its favour.
  if vim.fn.has("nvim-0.11") == 1 then
    local line = vim.api.nvim_buf_get_lines(bufnr, row, row + 1, false)[1] or ""
    return { line = row, character = vim.str_utfindex(line, encoding, col, false) }
  end
  return { line = row, character = vim.lsp.util.character_offset(bufnr, row, col, encoding) }
end

--- Whole lines `first` to `last` (counted from 1), as a range.
local function lines(first, last)
  return { start = { line = first - 1, character = 0 }, ["end"] = { line = last, character = 0 } }
end

--- The last visual selection as a range: exactly the characters selected
--- in characterwise mode, and whole lines in line and block modes.
local function selection(server, bufnr)
  -- The marks of a selection are set only once it ends.
  if vim.fn.mode():match("^[vV\22]") then
    vim.cmd("normal! \27")
  end
  local first = vim.api.nvim_buf_get_mark(bufnr, "<")
  local last = vim.api.nvim_buf_get_mark(bufnr, ">")
  if vim.fn.visualmode() ~= "v" then
    return lines(first[1], last[1])
  end
  -- The `>` mark is on the first byte of the last character selected; the
  -- range ends after its last byte, unless 'selection' leaves it out.
  local text = vim.api.nvim_buf_get_lines(bufnr, last[1] - 1, last[1], false)[1] or ""
  local after = last[2]
  if vim.o.selection ~= "exclusive" and after < #text then
    after = vim.str_utf_end(text, after + 1) + after + 1
  end
  return {
    start = position(server, bufnr, first[1] - 1, first[2]),
    ["end"] = position(server, bufnr, last[1] - 1, after),
  }
end

--- Ask the server to send `where` (a position or a range).
local function send(server, bufnr, where, handler)
  client.command(server, "gridpnt.send", { vim.uri_from_bufnr(bufnr), where }, handler, bufnr)
end

--- Whether an answer from gridpnt.send says no gridpnt was running.
local function nothing_running(err)
  return client.value(err.data, "running") == false
end

--- After a statement went through: say so, and if it went to a pane opened
--- here whose window was closed, show it again.
local function sent(connection)
  pane.reveal(pane.find(connection))
  vim.notify("gridpnt: sent", vim.log.levels.INFO)
end

--- Send `where` to the gridpnt just opened in `opened`, trying again until
--- it listens, it stops, or the time is up.
local function send_when_listening(server, bufnr, where, opened)
  local deadline = vim.uv.now() + START_TIMEOUT_MS
  local function try()
    send(server, bufnr, where, function(err)
      if not err then
        return vim.notify("gridpnt: sent", vim.log.levels.INFO)
      end
      if not nothing_running(err) then
        return vim.notify("gridpnt: " .. err.message, vim.log.levels.WARN)
      end
      if not pane.running(opened) then
        return vim.notify("gridpnt: stopped before it took the statement; its window says why", vim.log.levels.WARN)
      end
      if vim.uv.now() > deadline then
        local waited = START_TIMEOUT_MS / 1000
        return vim.notify(
          ("gridpnt: not listening after %d seconds; run the statement again once it is"):format(waited),
          vim.log.levels.WARN
        )
      end
      vim.defer_fn(try, RETRY_MS)
    end)
  end
  try()
end

--- Ask which connection to open gridpnt for, for a buffer that has none;
--- the buffer then uses it. `then_do(name)` follows the choice.
local function choose_connection(server, bufnr, prompt, then_do)
  local uri = vim.uri_from_bufnr(bufnr)
  client.command(server, "gridpnt.useConnection", { uri }, function(err, result)
    if err then
      return vim.notify("gridpnt: " .. err.message, vim.log.levels.WARN)
    end
    local names = client.value(result, "connections") or {}
    if #names == 0 then
      return vim.notify("gridpnt: there are no connections; add one with `gridpnt config set`", vim.log.levels.WARN)
    end
    vim.ui.select(names, { prompt = prompt }, function(name)
      if not name then
        return
      end
      client.command(server, "gridpnt.useConnection", { uri, name }, function(chosen)
        if chosen then
          return vim.notify("gridpnt: " .. chosen.message, vim.log.levels.WARN)
        end
        then_do(name)
      end, bufnr)
    end)
  end, bufnr)
end

--- No gridpnt is running for `connection` (nil: for the buffer, which has
--- no connection). Offer to open one, then send `where` to it.
local function offer(server, bufnr, where, connection)
  local function open_and_send(name)
    local opened = pane.open(name)
    if opened then
      send_when_listening(server, bufnr, where, opened)
    end
  end
  if not connection then
    return choose_connection(server, bufnr, "No gridpnt is running. Open one for", open_and_send)
  end
  local open = "Open gridpnt " .. connection
  vim.ui.select({ open }, { prompt = "No gridpnt is running for " .. connection }, function(choice)
    if choice == open then
      open_and_send(connection)
    end
  end)
end

--- Send to the gridpnt for the current buffer's connection the statement
--- under the cursor; with `selection = true` the last visual selection;
--- with `lines = { first, last }` those lines.
function M.send(opts)
  opts = opts or {}
  local bufnr = vim.api.nvim_get_current_buf()
  local server = client.for_buffer(bufnr)
  if not server then
    return client.missing(bufnr)
  end
  local where
  if opts.selection then
    where = selection(server, bufnr)
  elseif opts.lines then
    where = lines(opts.lines[1], opts.lines[2])
  else
    where = cursor(server)
  end
  send(server, bufnr, where, function(err, result)
    if not err then
      return sent(client.value(result, "connection"))
    end
    if nothing_running(err) then
      return offer(server, bufnr, where, client.value(err.data, "connection"))
    end
    vim.notify("gridpnt: " .. err.message, vim.log.levels.WARN)
  end)
end

--- Go to gridpnt for `connection`, or for the current buffer's connection:
--- the pane opened here if there is one, else a new one.
function M.open(connection)
  local function show(name)
    local existing = pane.find(name)
    if existing then
      return pane.focus(existing)
    end
    pane.open(name)
  end
  if connection then
    return show(connection)
  end
  local bufnr = vim.api.nvim_get_current_buf()
  local server = client.for_buffer(bufnr)
  if not server then
    return client.missing(bufnr)
  end
  client.command(server, "gridpnt.useConnection", { vim.uri_from_bufnr(bufnr) }, function(err, result)
    if err then
      return vim.notify("gridpnt: " .. err.message, vim.log.levels.WARN)
    end
    local current = client.value(result, "current")
    if current then
      return show(current)
    end
    choose_connection(server, bufnr, "Open gridpnt for", show)
  end, bufnr)
end

return M
