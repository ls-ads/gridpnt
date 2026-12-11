-- The user commands, the optional keys, and the reader for gridpnt://catalog/
-- buffers. The commands work with any language server called "gridpnt",
-- whether setup() started it or you did.

local client = require("gridpnt.client")

local M = {}

-- The keys `keymaps = true` maps in each buffer the server serves. Any of
-- them can be changed, or turned off with false, through `keymaps = { ... }`.
M.default_keys = {
  send = "<localleader>r",
  connection = "<localleader>c",
  dialect = "<localleader>d",
  find = "<localleader>f",
}

--- A command-line completer for the names one of the server's commands
--- lists: `field` of each item in the answer's `key`, or the item itself.
local function complete_from(command, key, field)
  return function(typed)
    local bufnr = vim.api.nvim_get_current_buf()
    local server = client.any(bufnr)
    if not server then
      return {}
    end
    local result = client.command_now(server, command, { vim.uri_from_bufnr(bufnr) }, bufnr)
    local names = {}
    for _, item in ipairs(client.value(result, key) or {}) do
      local name = field and item[field] or item
      if vim.startswith(name, typed) then
        table.insert(names, name)
      end
    end
    return names
  end
end

--- The argument of a command, or nil when there is none.
local function argument(command)
  return command.args ~= "" and command.args or nil
end

--- Define :GridpntSend (and its old name :GridpntRun), :GridpntConnection,
--- :GridpntDialect, :GridpntFind
--- and :GridpntOpen, and the reader for gridpnt://catalog/ buffers.
function M.define()
  local function gridpnt()
    return require("gridpnt")
  end
  local define = vim.api.nvim_create_user_command
  local connections = complete_from("gridpnt.useConnection", "connections")

  local function send(command)
    if command.range > 0 then
      gridpnt().send({ lines = { command.line1, command.line2 } })
    else
      gridpnt().send()
    end
  end
  define("GridpntSend", send, {
    range = true,
    desc = "Send the statement under the cursor, or the lines in the range, to gridpnt",
  })
  -- The old name, kept so existing mappings work (D-058).
  define("GridpntRun", send, { range = true, desc = "The old name of :GridpntSend" })

  define("GridpntConnection", function(command)
    gridpnt().connection(argument(command), { write = command.bang })
  end, {
    nargs = "?",
    bang = true,
    complete = connections,
    desc = "Choose the buffer's connection; with !, also write it on the first line",
  })

  define("GridpntDialect", function(command)
    gridpnt().dialect(argument(command), { write = command.bang })
  end, {
    nargs = "?",
    bang = true,
    complete = complete_from("gridpnt.useDialect", "dialects", "id"),
    desc = "Choose the buffer's dialect; with !, also write it on the first line",
  })

  define("GridpntFind", function(command)
    gridpnt().find(argument(command))
  end, { nargs = "?", desc = "Find a table, view or column in every connection's cached catalog" })

  define("GridpntOpen", function(command)
    gridpnt().open(argument(command))
  end, { nargs = "?", complete = connections, desc = "Go to gridpnt for the buffer's connection" })

  vim.api.nvim_create_autocmd("BufReadCmd", {
    group = vim.api.nvim_create_augroup("gridpnt.catalog", { clear = true }),
    pattern = "gridpnt://catalog/*",
    callback = function(event)
      require("gridpnt.find").read(event.buf, event.match)
    end,
    desc = "Show what gridpnt's catalog holds about the object",
  })
end

--- Map the keys `keys` asks for (true for the defaults) in `bufnr`.
function M.map(bufnr, keys)
  if keys == true then
    keys = M.default_keys
  elseif type(keys) == "table" then
    local chosen = keys
    keys = vim.tbl_extend("force", M.default_keys, chosen)
    -- `run` is the old name of `send` (D-058).
    if chosen.run ~= nil and chosen.send == nil then
      keys.send = chosen.run
    end
  else
    return
  end
  local function map(mode, lhs, rhs, desc)
    if lhs then
      vim.keymap.set(mode, lhs, rhs, { buffer = bufnr, desc = "gridpnt: " .. desc })
    end
  end
  local gridpnt = require("gridpnt")
  map("n", keys.send, gridpnt.send, "send the statement under the cursor")
  map("x", keys.send, function()
    gridpnt.send({ selection = true })
  end, "send the selection")
  map("n", keys.connection, gridpnt.connection, "choose the buffer's connection")
  map("n", keys.dialect, gridpnt.dialect, "choose the buffer's dialect")
  map("n", keys.find, gridpnt.find, "find in the catalog")
end

return M
