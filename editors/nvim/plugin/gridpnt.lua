-- gridpnt for Neovim. This file only defines the commands; nothing starts
-- until you call require("gridpnt").setup() or use a command. See :help
-- gridpnt.

if vim.g.loaded_gridpnt then
  return
end
vim.g.loaded_gridpnt = true

require("gridpnt.commands").define()
