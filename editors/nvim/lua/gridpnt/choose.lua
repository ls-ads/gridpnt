-- Choosing a buffer's connection or dialect, through the language server's
-- gridpnt.useConnection and gridpnt.useDialect commands.
--
-- A choice lasts until the server stops. The server answers each one with
-- the edit that writes it into the buffer's first-line `gridpnt:`
-- directive, so the plugin can offer to make it last.

local client = require("gridpnt.client")

local M = {}

--- The buffer's server, or nil after saying there is none.
local function server_for(bufnr)
  local server = client.for_buffer(bufnr)
  if not server then
    client.missing(bufnr)
  end
  return server
end

--- Whether the buffer's first line already says what `edit` (the
--- server's directive edit) would write.
local function written(bufnr, edit)
  return vim.api.nvim_buf_get_lines(bufnr, 0, 1, false)[1] == vim.trim(edit.newText)
end

--- Write `edit` into the buffer, unless it is there already.
local function write_directive(server, bufnr, edit)
  if not written(bufnr, edit) then
    vim.lsp.util.apply_text_edits({ edit }, bufnr, server.offset_encoding)
  end
end

--- Offer to write `edit` into the buffer, unless it is there already.
local function offer_directive(server, bufnr, edit, chosen)
  if written(bufnr, edit) then
    return
  end
  local keep = "Also write `" .. vim.trim(edit.newText) .. "` on line 1"
  vim.ui.select({ "For this session only", keep }, { prompt = "Using " .. chosen }, function(choice)
    if choice == keep then
      write_directive(server, bufnr, edit)
    end
  end)
end

--- Send `command` with `value` for the buffer. `directive` says what to do
--- with the directive the server answers: "write" it, "ask" first, or
--- "leave" it.
local function use(server, bufnr, command, value, directive)
  client.command(server, command, { vim.uri_from_bufnr(bufnr), value }, function(err, result)
    if err then
      return vim.notify("gridpnt: " .. err.message, vim.log.levels.WARN)
    end
    local edit = client.value(result, "directive")
    if not edit then
      return
    end
    if directive == "write" then
      write_directive(server, bufnr, edit)
    elseif directive == "ask" then
      offer_directive(server, bufnr, edit, value)
    end
  end, bufnr)
end

--- Use the connection `name` for the current buffer, or pick one from the
--- server's list when `name` is nil and offer to write it into the
--- directive. `opts.write` writes the directive without asking.
function M.connection(name, opts)
  opts = opts or {}
  local bufnr = vim.api.nvim_get_current_buf()
  local server = server_for(bufnr)
  if not server then
    return
  end
  if name then
    return use(server, bufnr, "gridpnt.useConnection", name, opts.write and "write" or "leave")
  end
  client.command(server, "gridpnt.useConnection", { vim.uri_from_bufnr(bufnr) }, function(err, result)
    if err then
      return vim.notify("gridpnt: " .. err.message, vim.log.levels.WARN)
    end
    local names = client.value(result, "connections") or {}
    if #names == 0 then
      return vim.notify("gridpnt: there are no connections; add one with `gridpnt config add`", vim.log.levels.WARN)
    end
    local current = client.value(result, "current")
    vim.ui.select(names, {
      prompt = "Connection for this buffer",
      format_item = function(item)
        return item == current and item .. " (in use)" or item
      end,
    }, function(choice)
      if choice then
        use(server, bufnr, "gridpnt.useConnection", choice, opts.write and "write" or "ask")
      end
    end)
  end, bufnr)
end

--- The same for the dialect: `name` is a dialect's id or another name it
--- goes by, such as `postgresql` or `kusto`.
function M.dialect(name, opts)
  opts = opts or {}
  local bufnr = vim.api.nvim_get_current_buf()
  local server = server_for(bufnr)
  if not server then
    return
  end
  if name then
    return use(server, bufnr, "gridpnt.useDialect", name, opts.write and "write" or "leave")
  end
  client.command(server, "gridpnt.useDialect", { vim.uri_from_bufnr(bufnr) }, function(err, result)
    if err then
      return vim.notify("gridpnt: " .. err.message, vim.log.levels.WARN)
    end
    local current = client.value(result, "current")
    vim.ui.select(client.value(result, "dialects") or {}, {
      prompt = "Dialect for this buffer",
      format_item = function(dialect)
        local item = dialect.name .. " (" .. dialect.id .. ")"
        return dialect.id == current and item .. " (in use)" or item
      end,
    }, function(choice)
      if choice then
        use(server, bufnr, "gridpnt.useDialect", choice.id, opts.write and "write" or "ask")
      end
    end)
  end, bufnr)
end

return M
