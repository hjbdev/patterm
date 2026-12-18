-- Waiting timers look for reports twice a second, and scanned every event.
create index timeline_events_process on timeline_events (process_id, created_at);
create index timeline_events_type on timeline_events (event_type, created_at);
