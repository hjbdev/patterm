-- Semantic search is gone: drop its index, and the triggers that queued every
-- message write for it.
drop trigger history_embedding_message_insert;
drop trigger history_embedding_message_delete;
drop trigger history_embedding_message_update;
drop table history_embedding_queue;
drop table history_embedding_state;
drop table history_embedding_passages;
drop table history_embedding_vectors;
