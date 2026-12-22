-- A stand-in for free DaVinci Resolve 21.1: the API calls craftlink uses, and the same missing
-- globals. FPS, ZERO (timeline start), INCLUSIVE (does endFrame count?) and SPEED_API are set by the test.
local open = io.open
local function class(methods) return function(o) return setmetatable(o or {}, { __index = methods }) end end
local uid = 0
local function newid() uid = uid + 1; return "id-" .. uid end

LOG = {}
local Media, Item, Folder, Pool, Timeline, Project = {}, {}, {}, {}, {}, {}
local media, item, folder, pool, tl, proj = class(Media), class(Item), class(Folder), class(Pool), class(Timeline), class(Project)

function Media:GetName() return (self.props["File Path"]:match("[^/\\]+$")) end
function Media:GetUniqueId() return self.id end
function Media:GetClipProperty(k) if k then return self.props[k] end return self.props end
function Media:ReplaceClip(p) self.props["File Path"] = p; return true end

function Folder:GetClipList() return self.clips end
function Folder:GetSubFolderList() return self.subs end
function Folder:GetName() return self.name end

function Item:GetUniqueId() return self.id end
function Item:GetName() return self.name or self.m:GetName() end
function Item:GetStart() return self.start end
function Item:GetEnd() return self.start + self.dur end
function Item:GetDuration() return self.dur end
function Item:GetMediaPoolItem() return self.m end
function Item:GetClipEnabled() return self.enabled ~= false end
function Item:SetClipEnabled(v) self.enabled = v; return true end
function Item:GetClipColor() return self.color or "" end
function Item:SetClipColor(c) self.color = c; return true end
function Item:GetSourceStartFrame() return self.s0 end
function Item:GetSourceEndFrame() return self.s1 end
function Item:SetProperties(p) for k, v in pairs(p) do if k == "Nope" or k == "AudioPan" then return false end LOG[#LOG + 1] = string.format("%s=%.4g", k, tonumber(v) or 0) end return true end
if SPEED_API then
  function Item:GetSpeed() return { Percentage = self.speed or 100 } end
  function Item:SetSpeed(o)
    if o.RippleTimeline then
      for k, l in pairs(T.v) do
        for _, i in ipairs(l) do if i ~= self and not (T.locks or {})["video" .. k] and i:GetEnd() > self:GetEnd() then i.dur = 1 end end
      end
      self.dur = math.floor(self.dur * math.abs(self.speed or 100) / math.abs(o.Percentage) + 0.5)
    end
    self.speed = o.Percentage
    -- The last frame of a file is never quite reached.
    local src = tonumber(self.m.props.FPS)
    local left = (tonumber(self.m.props.Frames) - self.s0 - 1) * FPS / src * 100 / math.abs(o.Percentage)
    if not o.RippleTimeline and self.dur > left then self.dur = math.floor(left) end
    return true
  end
end

local ROOT = folder({ name = "Master", clips = {}, subs = {} })
local current = ROOT
function Pool:GetRootFolder() return ROOT end
function Pool:SetCurrentFolder(f) current = f; return true end
function Pool:AddSubFolder(f, name) local n = folder({ name = name, clips = {}, subs = {} }); f.subs[#f.subs + 1] = n; return n end
function Pool:ImportMedia(paths)
  if paths[1]:find("missing") then return {} end
  local m = media({ id = newid(), props = { ["File Path"] = paths[1], FPS = paths[1]:find("rife") and 240 or FPS, Frames = paths[1]:find("short") and "120" or "2400", Type = "Video", Start = "0", Resolution = "1920x1080" } })
  current.clips[#current.clips + 1] = m
  return { m }
end

T = tl({ id = "tl-1", name = "Montage", v = { {}, {} }, a = { {} }, marks = {}, tc = nil })
function Pool:AppendToTimeline(l)
  local c = l[1]
  local n = c.endFrame - c.startFrame + (INCLUSIVE and 1 or 0)
  local src = tonumber(c.mediaPoolItem.props.FPS)
  local it = item({ id = newid(), m = c.mediaPoolItem, start = c.recordFrame, dur = math.floor(n * FPS / src + 0.5), s0 = c.startFrame, s1 = c.startFrame + n })
  local list = (c.mediaType == 2 and T.a or T.v)[c.trackIndex]
  list[#list + 1] = it
  LOG[#LOG + 1] = "append"
  return { it }
end

local LIST = { T }
function Pool:CreateEmptyTimeline(name)
  LIST[#LIST + 1] = tl({ id = newid(), name = name, v = { {} }, a = { {} }, marks = {} })
  return LIST[#LIST]
end
function Timeline:SetTrackLock(k, i, on) self.locks = self.locks or {}; self.locks[k .. i] = on; return true end
function Timeline:SetClipsLinked(items) LOG[#LOG + 1] = "link " .. #items; return true end
function Timeline:SetTrackEnable(k, i, on) LOG[#LOG + 1] = "track " .. k .. i .. tostring(on); return true end

function Timeline:GetName() return self.name end
function Timeline:GetUniqueId() return self.id end
function Timeline:GetStartFrame() return ZERO end
function Timeline:GetEndFrame() local e = ZERO for _, l in ipairs(self.v) do for _, i in ipairs(l) do e = math.max(e, i:GetEnd()) end end return e end
function Timeline:GetTrackCount(k) return k == "video" and #self.v or k == "audio" and #self.a or 0 end
function Timeline:GetItemListInTrack(k, i) return (k == "video" and self.v or self.a)[i] or {} end
function Timeline:GetSettings() return { timelineFrameRate = FPS, timelineResolutionWidth = "1920", timelineResolutionHeight = "1080", timelineDropFrameTimecode = "0" } end
function Timeline:AddTrack(k) local l = k == "video" and self.v or self.a; l[#l + 1] = {}; return true end
function Timeline:GetIsTrackLocked() return false end
function Timeline:GetSelectedClips() return SELECTED or {} end
function Timeline:GetCurrentVideoItem() return self.v[1][1] end
function Timeline:GetCurrentTimecode() return self.tc or "01:00:02:00" end
function Timeline:SetCurrentTimecode(t) self.tc = t; return true end
function Timeline:AddMarker(f, c, n, note, d, data) if self.marks[f] or n == "" then return false end self.marks[f] = { color = c, name = n, customData = data or "" }; return true end
function Timeline:GetMarkers() return self.marks end
function Timeline:DeleteMarkerByCustomData(d) for f, m in pairs(self.marks) do if m.customData == d then self.marks[f] = nil; return true end end return false end
function Timeline:DeleteClips(items)
  for _, x in ipairs(items) do for _, l in ipairs(self.v) do for i = #l, 1, -1 do if l[i] == x then table.remove(l, i); LOG[#LOG + 1] = "delete" end end end end
  return true
end
T.marks[30] = { color = "Red", name = "mine", customData = "" }

function Project:GetName() return "Édit 🎬" end
function Project:GetCurrentTimeline() return T end
function Project:GetTimelineCount() return #LIST end
function Project:GetTimelineByIndex(i) return LIST[i] end
function Project:SetCurrentTimeline(t) T = t; return true end
function Project:GetMediaPool() return pool() end
function Project:GetSettings() return {} end
function Project:ExportCurrentFrameAsStill(p) local f = open(p, "wb"); f:write("\255\216jpeg\255\217"); f:close(); return true end
function Project:IsRenderingInProgress() return false end
function Project:GetRenderCodecs() return { ["H.264"] = "H264" } end
function Project:SetCurrentRenderFormatAndCodec(_, c) return c == "H264" end
function Project:SetRenderSettings(s) return s.VideoQuality == nil end -- free 21.1 refuses it for H.264
function Project:AddRenderJob() return "job-1" end
function Project:StartRendering() return true end
function Project:GetRenderJobStatus() return { JobStatus = "Complete", CompletionPercentage = 100 } end

local P = proj()
resolve = {
  GetProductName = function() return "DaVinci Resolve" end, GetVersionString = function() return "21.1.0.17" end, LOG = LOG, GetCurrentPage = function() return "edit" end,
  IsStudio = function() return false end, OpenPage = function() return true end,
  GetProjectManager = function() return { GetCurrentProject = function() return P end, SaveProject = function() return true end } end,
}

-- Fusion's file API, as the free edition has it.
local data = {}
fusion = {
  GetData = function(_, k) return data[k] end, SetData = function(_, k, v) data[k] = v end,
  OpenFile = function(_, path, mode)
    local f = open(path, mode == 1 and "rb" or "wb")
    if not f then return nil end
    return { ReadLine = function() return f:read("*l") end, WriteLine = function(_, s) f:write(s, "\n") end, Flush = function() f:flush(); return true end, Close = function() f:close() end }
  end,
}

-- A first clip: 2 s at 25% from a 240 fps file, 1 s into the timeline.
do
  local m = pool():ImportMedia({ "/media/asuna rife.mp4" })[1]
  T.v[1][1] = item({ id = "clip-a", m = m, start = ZERO + FPS, dur = 2 * FPS, s0 = 240, s1 = 240 + 120, speed = 25 })
  local n = pool():ImportMedia({ "/media/mai.mp4" })[1]
  T.v[1][2] = item({ id = "clip-b", m = n, start = ZERO + 3 * FPS, dur = FPS, s0 = 0, s1 = FPS - 1 })
end

print = function() end
io, require, package, debug, ffi, jit, dofile = nil
os.execute, os.remove, os.rename, os.exit = nil
