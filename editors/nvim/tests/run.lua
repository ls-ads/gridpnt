-- Runs one case of the plugin's tests in a headless Neovim:
--
--   nvim --headless --clean -l editors/nvim/tests/run.lua CASE
--
-- tests/nvim_plugin.rs runs each case against the gridpnt that cargo
-- built, in a sandbox of its own (see helpers.lua for what it provides).
-- A case fails by raising an error, which makes Neovim exit with status 1.

local tests = vim.fn.fnamemodify(debug.getinfo(1, "S").source:sub(2), ":p:h")
package.path = tests .. "/?.lua;" .. package.path

-- On Windows, so that gridpnt in a pane draws in its window (console.lua
-- says why).
require("console").use_for_terminals()

-- Load the plugin as Neovim loads any plugin on 'runtimepath'.
vim.opt.runtimepath:prepend(vim.fn.fnamemodify(tests, ":h"))
vim.cmd.runtime("plugin/gridpnt.lua")

local cases = require("cases")
local name = arg[1]
local case = cases[name]
if not case then
  error("no test case called " .. tostring(name))
end
case()
require("helpers").finish()
