-- Self-written Phase 99 CI test fixture: co-op objectives, triggers, non-transitive alliances,
-- and unsupported cosmetic calls tracked in the report.
local ScenarioUtils = import('/lua/sim/ScenarioUtilities.lua')
local ScenarioFramework = import('/lua/ScenarioFramework.lua')
local Objectives = ScenarioFramework.Objectives

local guardDied = false

function OnPopulate(scenario)
    ScenarioUtils.InitializeArmies()
    -- Non-transitive alliance matrix: ARMY_1 allies ARMY_2, ARMY_2 allies ARMY_3, ARMY_1 enemies ARMY_3.
    SetAlliance('ARMY_1', 'ARMY_2', 'Ally')
    SetAlliance('ARMY_2', 'ARMY_3', 'Ally')
    SetAlliance('ARMY_1', 'ARMY_3', 'Enemy')
    -- Cosmetic unsupported calls should be recorded without aborting the script.
    CreatePropHPR('/props/test.bp', 10, 0, 10, 0, 0, 0)
    CreateSplat({10, 0, 10}, 0, '/textures/test.dds', 4, 4, 100, 0, -1)
end

function OnStart(self)
    ScenarioFramework.Dialogue({ { text = 'Protect the relay and eliminate the raider.' } })
    local target = CreateUnitHPR('UEL0201', 'ARMY_3', 100, 0, 100, 0, 0, 0)
    ScenarioInfo.KillObj = Objectives.Kill('primary', 'incomplete', 'Destroy Raider', 'Destroy the hostile unit', {
        Units = { target },
    })
    ScenarioFramework.CreateUnitDeathTrigger(function()
        guardDied = true
        ScenarioFramework.EndOperation(true, true, false, false)
    end, target)
    ForkThread(function()
        WaitSeconds(1.0)
        if target and not target:IsDead() then
            target:Kill()
        end
    end)
end
