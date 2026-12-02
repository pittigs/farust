-- Self-written Phase 99 CI test fixture: survival wave loop with CreateResources override,
-- build restrictions, unit OnKilled callback, and scripted victory.
local ScenarioUtils = import('/lua/sim/ScenarioUtilities.lua')
local ScenarioFramework = import('/lua/ScenarioFramework.lua')
local Objectives = import('/lua/SimObjectives.lua')

ScenarioUtils.CreateResources = function()
    CreateResourceDeposit('Mass', 40, 0, 40, 1)
    CreateResourceDeposit('Hydrocarbon', 60, 0, 60, 3)
end

local kills = 0
local waveCount = 0

function OnPopulate(scenario)
    ScenarioUtils.InitializeArmies()
    SetAlliance('ARMY_1', 'ARMY_2', 'Ally')
    SetAlliance('ARMY_1', 'ARMY_WAVE', 'Enemy')
    SetAlliance('ARMY_2', 'ARMY_WAVE', 'Enemy')
    SetIgnoreArmyUnitCap('ARMY_WAVE', true)
    AddBuildRestriction('ARMY_1', categories.EXPERIMENTAL)
    ScenarioFramework.SimAnnouncement('Fixture Survival', 'Defend against two waves')
end

function OnStart(self)
    ScenarioInfo.SurviveObj = Objectives.Timer('primary', 'incomplete', 'Survive Waves', 'Hold out', {
        Timer = 6,
        ExpireResult = 'complete',
    })
    ForkThread(WaveLoop)
end

function WaveLoop()
    WaitSeconds(0.5)
    for w = 1, 2 do
        waveCount = w
        local u = CreateUnitHPR('UEL0201', 'ARMY_WAVE', 140, 0, 140, 0, 0, 0)
        if u then
            u.OldOnKilled = u.OnKilled
            u.OnKilled = function(self, instigator, kind, overkill)
                kills = kills + 1
            end
            IssueAggressiveMove({u}, VECTOR3(40, 0, 40))
        end
        WaitSeconds(1.5)
    end
    WaitSeconds(2.0)
    GetArmyBrain('ARMY_1'):OnVictory()
    GetArmyBrain('ARMY_2'):OnVictory()
    GetArmyBrain('ARMY_WAVE'):OnDefeat()
    EndGame()
end
