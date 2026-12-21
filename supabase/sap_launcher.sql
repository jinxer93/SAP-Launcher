-- SAP Launcher Dashboard v0.7.0: cloud sync.
--
-- Run once in the Supabase SQL editor of the project that holds the sync
-- account (sync@example.com). It only ADDS objects; nothing that exists is changed.
--
-- One JSON document per signed-in user (tiles, settings, to-dos, scheduled
-- tasks; never credentials). Rows are scoped by auth.uid(), so no household
-- or other app table is involved. Clients read their own row through RLS and
-- write only through sap_launcher_push(), which uses optimistic concurrency
-- (the expected revision) so two PCs can never silently overwrite each other.
--
-- The meal-planner baseline revokes default privileges on new objects, so the
-- grants below are explicit.

begin;

create table public.sap_launcher_sync (
  user_id    uuid primary key default auth.uid()
             references auth.users(id) on delete cascade,
  doc        jsonb  not null,
  revision   bigint not null check (revision > 0),
  device     text   check (length(device) <= 64),
  updated_at timestamptz not null default now()
);

alter table public.sap_launcher_sync enable row level security;

-- Read: own row only. No insert/update/delete grants; writes go through the RPC.
create policy "own sync row" on public.sap_launcher_sync
  for select to authenticated using (user_id = (select auth.uid()));

revoke all on table public.sap_launcher_sync from anon, authenticated;
grant select on table public.sap_launcher_sync to authenticated;

-- Stores p_doc if the row is still at p_expected (0 = no row yet).
-- Returns the new revision, or NULL when another PC pushed first
-- (the client then pulls, merges and pushes again).
create or replace function public.sap_launcher_push(
  p_expected bigint,
  p_doc      jsonb,
  p_device   text default null
) returns bigint
language plpgsql
security definer
set search_path = ''
as $$
declare
  uid     uuid := auth.uid();
  new_rev bigint;
begin
  if uid is null then
    raise exception 'Sign-in required';
  end if;
  if p_doc->>'app' is distinct from 'sap-launcher'
     or jsonb_typeof(p_doc->'launchers') is distinct from 'array'
     or jsonb_typeof(p_doc->'todos')     is distinct from 'array'
     or jsonb_typeof(p_doc->'schedules') is distinct from 'array' then
    raise exception 'Invalid sync document';
  end if;
  if octet_length(p_doc::text) > 1048576 then
    raise exception 'Sync document too large';
  end if;

  if p_expected = 0 then
    insert into public.sap_launcher_sync (user_id, doc, revision, device)
    values (uid, p_doc, 1, left(p_device, 64))
    on conflict (user_id) do nothing
    returning revision into new_rev;
  else
    update public.sap_launcher_sync
       set doc = p_doc,
           revision = revision + 1,
           device = left(p_device, 64),
           updated_at = now()
     where user_id = uid
       and revision = p_expected
    returning revision into new_rev;
  end if;

  return new_rev;  -- NULL = conflict
end
$$;

revoke all on function public.sap_launcher_push(bigint, jsonb, text) from public, anon;
grant execute on function public.sap_launcher_push(bigint, jsonb, text) to authenticated;

commit;
