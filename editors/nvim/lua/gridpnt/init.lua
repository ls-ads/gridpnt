-- gridpnt for Neovim: the editor half of gridpnt's companion. (EDIT-011)
--
-- Everything an editor can have over the Language Server Protocol comes
-- from `gridpnt lsp`, so every editor gets it. This plugin starts that
-- server and adds only what the protocol cannot do: send a statement to the
-- gridpnt beside the editor (opening one if none is running), pick a
-- buffer's connection and dialect from a list, and find catalog objects.
-- It runs nothing itself, and stores nothing. See :help gridpnt.

local config = require("gridpnt.config")

local M = {}

--- Start the language server for `bufnr`, or attach the buffer to the one
--- already running: one server serves every buffer, in every language.
local function start(bufnr)
  -- Only documents: not the special buffers other plugins make, such as
  -- an old revision of a .sql file in a diff view.
  if vim.bo[bufnr].buftype ~= "" then
    return
  end
  local cmd = vim.list_extend(vim.deepcopy(config.options.cmd), { "lsp" })
  if config.options.target then
    table.insert(cmd, config.options.target)
  end
  vim.lsp.start({ name = "gridpnt", cmd = cmd }, {
    bufnr = bufnr,
    reuse_client = function(client, wanted)
      return client.name == wanted.name
    end,
  })
end

--- Start `gridpnt lsp` for every query-language buffer, define the commands
--- and, if asked, map the keys. See :help gridpnt-setup for `opts`.
function M.setup(opts)
  config.set(opts)
  -- The commands are usually defined already, by plugin/gridpnt.lua; not
  -- when a plugin manager loads only lua/.
  require("gridpnt.commands").define()

  local filetypes = config.options.filetypes or require("gridpnt.filetypes").register()
  local group = vim.api.nvim_create_augroup("gridpnt", { clear = true })
  vim.api.nvim_create_autocmd("FileType", {
    group = group,
    pattern = filetypes,
    callback = function(event)
      start(event.buf)
    end,
    desc = "Start gridpnt's language server",
  })
  if config.options.keymaps then
    vim.api.nvim_create_autocmd("LspAttach", {
      group = group,
      callback = function(event)
        local client = vim.lsp.get_client_by_id(event.data.client_id)
        if client and client.name == "gridpnt" then
          require("gridpnt.commands").map(event.buf, config.options.keymaps)
        end
      end,
      desc = "Map gridpnt's keys",
    })
  end
  -- Buffers opened before setup() ran.
  for _, bufnr in ipairs(vim.api.nvim_list_bufs()) do
    if vim.api.nvim_buf_is_loaded(bufnr) and vim.tbl_contains(filetypes, vim.bo[bufnr].filetype) then
      start(bufnr)
    end
  end
end

--- Send the statement under the cursor to gridpnt, which runs it;
--- `{ selection = true }` sends the last visual selection,
--- `{ lines = { first, last } }` lines.
function M.send(opts)
  require("gridpnt.send").send(opts)
end

--- The old name of send(), kept for configurations that call it (D-058).
M.run = M.send

--- Choose the current buffer's connection: `name`, or one picked from a
--- list. `{ write = true }` also writes it into the `gridpnt:` directive.
function M.connection(name, opts)
  require("gridpnt.choose").connection(name, opts)
end

--- Choose the current buffer's dialect, as connection() does.
function M.dialect(name, opts)
  require("gridpnt.choose").dialect(name, opts)
end

--- Find tables, views and columns in every connection's cached catalog.
--- `{ action = "insert" }` or `"details"` says what to do with the one
--- picked, instead of asking.
function M.find(query, opts)
  require("gridpnt.find").find(query, opts)
end

--- Go to gridpnt for `connection`, or for the buffer's connection, opening
--- it in a terminal window if this Neovim has not opened it already.
function M.open(connection)
  require("gridpnt.send").open(connection)
end

return M
