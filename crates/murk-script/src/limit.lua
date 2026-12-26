-- Runs before any script. What is used later is kept in locals, as a script may replace
-- any global.
local check, made_up, quick, search = ...
local pcall0, load0, setmetatable0, getmetatable0 = pcall, load, setmetatable, getmetatable
local rawget, type, error, tonumber, select = rawget, type, error, tonumber, select
local create, resume, close = coroutine.create, coroutine.resume, coroutine.close
local status = coroutine.status
local rawlen0, tostring0, tointeger = rawlen, tostring, math.tointeger

-- Lua would give our own line for this, the most common mistake there is.
local function expect(t, name)
  if type(t) ~= "table" then
    error("bad argument #1 to '" .. name .. "' (table expected, got " .. type(t) .. ")", 3)
  end
end

-- They read files.
dofile, loadfile = nil, nil

-- A script that catches the error and tries again would never end, so whatever catches
-- errors passes this one on.
local function passed(...) check() return ... end
function pcall(...) return passed(pcall0(...)) end

-- Compiled code is not checked by Lua. Made up by hand, it reads and writes memory.
function load(source, name, _, ...) return passed(load0(source, name, "t", ...)) end

-- After an error of the clock Lua calls the handler with the clock switched off.
local pcall1 = pcall
local function told(handler, fine, ...)
  if fine then return true, ... end
  return false, (select(2, pcall1(handler, ...)))
end
function xpcall(f, handler, ...) return told(handler, pcall1(f, ...)) end

-- The clock is off in there as well.
function setmetatable(t, meta)
  expect(t, "setmetatable")
  if type(meta) == "table" and rawget(meta, "__gc") ~= nil then
    error("scripts cannot use __gc", 2)
  end
  return setmetatable0(t, meta)
end

-- In a coroutine that the clock has stopped it stays off, and closing one calls
-- `__close`. Marked before it runs, as we may be stopped ourselves right after.
local stopped = setmetatable0({}, {__mode = "k"})
local function back(co, ...)
  check()
  stopped[co] = nil
  return ...
end
local function again(co, ...)
  if type(co) ~= "thread" or status(co) ~= "suspended" then return resume(co, ...) end
  stopped[co] = true
  return back(co, resume(co, ...))
end
local function shut(co)
  if type(co) == "thread" and stopped[co] then error("cannot close this coroutine", 2) end
  return passed(close(co))
end
coroutine.resume, coroutine.close = again, shut
local function unwrapped(co, fine, ...)
  if fine then return ... end
  local e = ...
  if status(co) == "dead" then e = select(2, shut(co)) or e end
  error(e, type(e) == "string" and 2 or 0)
end
function coroutine.wrap(f)
  local co = create(f)
  return function(...) return unwrapped(co, again(co, ...)) end
end

-- These count in one go to whatever length they are told.
local move, insert, remove, sort = table.move, table.insert, table.remove, table.sort
local concat, rep = table.concat, string.rep
local function real(t)
  if getmetatable0(t) ~= nil and made_up(t) then
    error("not for a table with __len", 3)
  end
  -- With holes in it a small table can seem as long as this.
  if rawlen0(t) > 5000000 then error("too many values", 3) end
end
function table.concat(t, sep, first, last)
  expect(t, "concat")
  if last == nil then last = #t end
  local many = (tonumber(last) or 0) + 0.0 - (tonumber(first) or 1)
  if not (many < 5000000) then error("too many values to join", 2) end
  return concat(t, sep, first, last)
end
-- Nothing, however often, takes no memory, but time.
function string.rep(s, n, sep)
  if s == "" and (sep == nil or sep == "") and tonumber(n) then return "" end
  return rep(s, n, sep)
end

-- One call can take years. Only those that might are looked at more closely, and what
-- is not a text or a pattern is for Lua to complain about.
local function tried(all, s, pattern, init)
  if type(s) == "number" then s = tostring0(s) end
  if type(pattern) == "number" then pattern = tostring0(pattern) end
  if type(s) ~= "string" or type(pattern) ~= "string" or quick(#s, pattern) then return end
  local at = tointeger(tonumber(init) or 1) or 1
  if at < 0 then at = at < -#s and 1 or #s + at + 1 elseif at == 0 then at = 1 end
  if at <= #s + 1 then search(s, pattern, at - 1, all) end
end
local find, match, gmatch, gsub = string.find, string.match, string.gmatch, string.gsub
function string.find(s, pattern, init, plain)
  if not plain then tried(false, s, pattern, init) end
  return find(s, pattern, init, plain)
end
function string.match(s, pattern, init)
  tried(false, s, pattern, init)
  return match(s, pattern, init)
end
function string.gmatch(s, pattern, init)
  tried(true, s, pattern, init)
  return gmatch(s, pattern, init)
end
function string.gsub(s, pattern, ...)
  tried(true, s, pattern)
  return gsub(s, pattern, ...)
end
function table.move(from, first, last, ...)
  local many = (tonumber(last) or 0) + 0.0 - (tonumber(first) or 0)
  if not (many < 5000000) then error("too many values to move", 2) end
  return move(from, first, last, ...)
end
function table.insert(t, ...)
  expect(t, "insert")
  real(t)
  return insert(t, ...)
end
function table.remove(t, ...)
  expect(t, "remove")
  real(t)
  return remove(t, ...)
end
function table.sort(t, ...)
  expect(t, "sort")
  real(t)
  return sort(t, ...)
end
