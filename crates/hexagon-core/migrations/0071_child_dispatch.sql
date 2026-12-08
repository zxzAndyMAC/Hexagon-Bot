-- I06: only host-proved dispatch facts participate in reverse navigation.
CREATE INDEX child_dispatch_call ON events(project_id,json_extract(execution_facts,'$.spawn_call'),id)
 WHERE json_extract(execution_facts,'$.spawn_call') IS NOT NULL;
CREATE INDEX child_dispatch_members ON events(project_id,json_extract(execution_facts,'$.dispatch'),kind,id)
 WHERE json_extract(execution_facts,'$.dispatch') IS NOT NULL;
