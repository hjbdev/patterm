-- Semantic search is gone. Its index was built from the messages, which stay.
-- The freed pages are reused; the file doesn't shrink.
drop trigger history_embedding_message_insert;
drop trigger history_embedding_message_delete;
drop trigger history_embedding_message_update;
drop table history_embedding_queue;
drop table history_embedding_state;
drop table history_embedding_passages;
drop table history_embedding_vectors;
