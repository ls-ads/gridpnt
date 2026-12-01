-- The plugin's options: what setup() takes, and what the commands use when
-- setup() was never called (with a language server you start yourself).

local M = {}

M.defaults = {
  -- The gridpnt program, with any words that must come before its own.
  cmd = { "gridpnt" },
  -- A connection, or a database file, that documents use unless they name
  -- another: the server runs as `gridpnt lsp TARGET`.
  target = nil,
  -- The filetypes to start the server for. nil means every query language
  -- gridpnt reads (see gridpnt.filetypes).
  filetypes = nil,
  -- Where gridpnt opens when you run a statement and none is running:
  -- "float", "split", "vsplit" or "tab".
  pane = "float",
  -- false for no keys, true for the default keys, or a table of keys by
  -- action (see gridpnt.commands).
  keymaps = false,
}

M.options = vim.deepcopy(M.defaults)

local PANES = { float = true, split = true, vsplit = true, tab = true }

--- Take the options given to setup(), on top of the defaults.
function M.set(opts)
  local options = vim.tbl_extend("force", vim.deepcopy(M.defaults), opts or {})
  if type(options.cmd) == "string" then
    options.cmd = { options.cmd }
  end
  if type(options.cmd) ~= "table" or #options.cmd == 0 then
    error("gridpnt: `cmd` must name the gridpnt program, such as { \"gridpnt\" }")
  end
  if not PANES[options.pane] then
    error("gridpnt: `pane` must be \"float\", \"split\", \"vsplit\" or \"tab\"")
  end
  -- A file target is made absolute, so a gridpnt opened later from another
  -- working directory finds the same file.
  if options.target and vim.fn.filereadable(options.target) == 1 then
    options.target = vim.fn.fnamemodify(options.target, ":p")
  end
  M.options = options
end

return M
