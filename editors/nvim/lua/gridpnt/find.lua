-- Finding catalog objects in every connection's cached catalog, with the
-- language server's workspace symbols.
--
-- A catalog object has no file: its location is a gridpnt://catalog/ URI
-- naming the connection and the object's path. The server's
-- gridpnt.describe command turns one into the name a query writes and a
-- card of what the catalog holds. The plugin inserts the one or shows the
-- other, and fills a buffer opened on such a URI with the card, so jumping
-- to a symbol from vim.lsp.buf.workspace_symbol() or a picker built on it
-- shows the object instead of an empty buffer.

local client = require("gridpnt.client")

local M = {}

-- What each LSP symbol kind stands for in a catalog.
local KINDS = { [2] = "schema", [3] = "catalog", [5] = "table", [8] = "column", [11] = "view" }

--- Ask the server about the object at a catalog URI; `handler(err, found)`
--- gets { connection, name, markdown }.
local function describe(server, uri, handler)
  client.command(server, "gridpnt.describe", { uri }, handler)
end

--- Put `name` after the cursor of window `win`, as `p` would.
local function insert(win, name)
  if not vim.api.nvim_win_is_valid(win) then
    return
  end
  local ok, problem = pcall(vim.api.nvim_win_call, win, function()
    vim.api.nvim_put({ name }, "c", true, true)
  end)
  if not ok then
    vim.notify("gridpnt: cannot insert " .. name .. ": " .. tostring(problem), vim.log.levels.WARN)
  end
end

--- Show a card in a float beside the cursor, as hover does.
local function show(found)
  vim.lsp.util.open_floating_preview(vim.split(found.markdown, "\n"), "markdown", {
    border = "rounded",
    title = " " .. found.connection .. " ",
    focus_id = "gridpnt.describe",
  })
end

--- How a symbol reads in the picker: its name, kind and where it is.
local function label(symbol)
  return ("%s  %s  %s"):format(symbol.name, KINDS[symbol.kind] or "", symbol.containerName or "")
end

--- Search the cached catalogs of every connection for `query`, pick an
--- object, then insert its name at the cursor or show its card. `query`
--- nil asks for it; `opts.action` ("insert" or "details") skips asking what
--- to do with the object.
function M.find(query, opts)
  opts = opts or {}
  local bufnr, win = vim.api.nvim_get_current_buf(), vim.api.nvim_get_current_win()
  local server = client.any(bufnr)
  if not server then
    return client.missing(bufnr)
  end
  local function act(found, action)
    if action == "insert" then
      insert(win, found.name)
    elseif action == "details" then
      show(found)
    end
  end
  local function chosen(symbol)
    if not symbol then
      return
    end
    describe(server, symbol.location.uri, function(err, found)
      if err then
        return vim.notify("gridpnt: " .. err.message, vim.log.levels.WARN)
      end
      if opts.action then
        return act(found, opts.action)
      end
      local actions = { "insert", "details" }
      vim.ui.select(actions, {
        prompt = found.name,
        format_item = function(action)
          return action == "insert" and "Insert " .. found.name or "Show details"
        end,
      }, function(action)
        act(found, action)
      end)
    end)
  end
  local function search(text)
    client.request(server, "workspace/symbol", { query = text }, function(err, symbols)
      if err then
        return vim.notify("gridpnt: " .. err.message, vim.log.levels.WARN)
      end
      if not symbols or #symbols == 0 then
        return vim.notify("gridpnt: nothing in the cached catalogs matches " .. vim.inspect(text), vim.log.levels.INFO)
      end
      vim.ui.select(symbols, { prompt = "Catalog objects", format_item = label, kind = "gridpnt.symbol" }, chosen)
    end, bufnr)
  end
  if query then
    return search(query)
  end
  vim.ui.input({ prompt = "Find in the catalog: " }, function(text)
    if text then
      search(text)
    end
  end)
end

--- Fill `bufnr`, opened on the catalog URI `uri`, with the object's card.
function M.read(bufnr, uri)
  vim.bo[bufnr].buftype = "nofile"
  vim.bo[bufnr].swapfile = false
  vim.bo[bufnr].filetype = "markdown"
  local function fill(lines)
    vim.bo[bufnr].modifiable = true
    vim.api.nvim_buf_set_lines(bufnr, 0, -1, false, lines)
    vim.bo[bufnr].modifiable = false
  end
  local server = client.any(bufnr)
  if not server then
    return fill({ "No gridpnt language server is running to describe " .. uri })
  end
  fill({ "Reading " .. uri })
  describe(server, uri, function(err, found)
    if vim.api.nvim_buf_is_valid(bufnr) then
      fill(err and { err.message } or vim.split(found.markdown, "\n"))
    end
  end)
end

return M
