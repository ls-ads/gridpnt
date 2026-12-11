-- Talking to the gridpnt language server through Neovim's own LSP client,
-- the same way on every Neovim from 0.10.

local M = {}

-- Neovim 0.11 made the client's methods take `self` (client:request).
local methods_take_self = vim.fn.has("nvim-0.11") == 1

--- The gridpnt language server serving `bufnr`, or nil.
function M.for_buffer(bufnr)
  return vim.lsp.get_clients({ bufnr = bufnr, name = "gridpnt" })[1]
end

--- The buffer's server, or any gridpnt server: catalog searches are not
--- about one buffer.
function M.any(bufnr)
  return M.for_buffer(bufnr) or vim.lsp.get_clients({ name = "gridpnt" })[1]
end

--- Say that `bufnr` has no gridpnt language server.
function M.missing(bufnr)
  local filetype = vim.bo[bufnr].filetype
  vim.notify(
    ("gridpnt: no gridpnt language server for this buffer (filetype %q); see :help gridpnt-setup"):format(filetype),
    vim.log.levels.WARN
  )
end

--- Send a request; `handler(err, result)` gets the answer.
function M.request(client, method, params, handler, bufnr)
  local function answered(err, result)
    handler(err, result)
  end
  if methods_take_self then
    return client:request(method, params, answered, bufnr)
  end
  return client.request(method, params, answered, bufnr)
end

--- Run one of the server's commands, such as gridpnt.send.
function M.command(client, command, arguments, handler, bufnr)
  return M.request(client, "workspace/executeCommand", { command = command, arguments = arguments }, handler, bufnr)
end

--- The same, waiting up to a second for the answer, for command-line
--- completion. nil when there is none.
function M.command_now(client, command, arguments, bufnr)
  local params = { command = command, arguments = arguments }
  local reply
  if methods_take_self then
    reply = client:request_sync("workspace/executeCommand", params, 1000, bufnr)
  else
    reply = client.request_sync("workspace/executeCommand", params, 1000, bufnr)
  end
  return reply and reply.result
end

--- A field of an answer, with JSON's null read as nil. (Not `t and t[key]
--- or nil`, which would turn a false field into nil.)
function M.value(answer, key)
  if type(answer) ~= "table" or answer[key] == vim.NIL then
    return nil
  end
  return answer[key]
end

return M
