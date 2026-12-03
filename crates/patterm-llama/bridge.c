// llama.cpp's parameter structs change between releases, so they are only
// filled in here, against the vendored headers.

#include "llama.h"
#include <stdio.h>
#include <stdlib.h>

static void log_errors(enum ggml_log_level level, const char *text, void *data) {
    (void)data;
    if (level == GGML_LOG_LEVEL_ERROR) fputs(text, stderr);
}

void patterm_llama_init(void) {
    llama_log_set(log_errors, NULL);
    llama_backend_init();
}

struct llama_model *patterm_llama_load(const char *path) {
    struct llama_model_params params = llama_model_default_params();
    params.n_gpu_layers = 0;
    params.load_mode = LLAMA_LOAD_MODE_MMAP;
    return llama_model_load_from_file(path, params);
}

// The batch is one token longer than the context, as node-llama-cpp sizes it
// for sliding-window models.
struct llama_context *patterm_llama_context(struct llama_model *model, int32_t length, int32_t threads) {
    struct llama_context_params params = llama_context_default_params();
    params.n_ctx = (uint32_t)length;
    params.n_batch = (uint32_t)length + 1;
    params.n_ubatch = params.n_batch;
    params.n_threads = threads;
    params.n_threads_batch = threads;
    params.embeddings = true;
    params.flash_attn_type = LLAMA_FLASH_ATTN_TYPE_AUTO;
    params.no_perf = true;
    params.swa_full = false;
    params.kv_unified = false;
    return llama_init_from_model(model, params);
}

// Embeds text as node-llama-cpp does: tokens without special-token parsing,
// cut to limit - 4, then BOS and EOS where the vocabulary adds them. Copies
// the pooled vector into out, which holds llama_model_n_embd_out floats.
// Returns 1, 0 when the text has no tokens, or -1 on failure.
int32_t patterm_llama_embed(struct llama_model *model, struct llama_context *ctx, const char *text, int32_t bytes,
                            int32_t limit, float *out) {
    if (limit <= 4) return -1;
    const struct llama_vocab *vocab = llama_model_get_vocab(model);
    int32_t count = -llama_tokenize(vocab, text, bytes, NULL, 0, false, false);
    if (count <= 0) return 0;
    llama_token *tokens = malloc(sizeof(*tokens) * ((size_t)count + 2));
    if (!tokens) return -1;
    if (llama_tokenize(vocab, text, bytes, tokens + 1, count, false, false) != count) {
        free(tokens);
        return -1;
    }
    if (count > limit - 4) count = limit - 4;

    int32_t start = 1;
    const llama_token bos = llama_vocab_bos(vocab);
    const llama_token eos = llama_vocab_eos(vocab);
    if (llama_vocab_get_add_bos(vocab) && bos >= 0 && tokens[1] != bos) {
        tokens[--start] = bos;
        count++;
    }
    if (llama_vocab_get_add_eos(vocab) && eos >= 0 && tokens[start + count - 1] != eos) {
        tokens[start + count++] = eos;
    }

    llama_memory_t memory = llama_get_memory(ctx);
    if (memory) llama_memory_seq_rm(memory, 0, 0, -1);
    struct llama_batch batch = llama_batch_init(count, 0, 1);
    batch.n_tokens = count;
    for (int32_t i = 0; i < count; ++i) {
        batch.token[i] = tokens[start + i];
        batch.pos[i] = i;
        batch.n_seq_id[i] = 1;
        batch.seq_id[i][0] = 0;
        batch.logits[i] = i + 1 == count;
    }
    free(tokens);
    int32_t status = llama_decode(ctx, batch);
    llama_batch_free(batch);
    if (status != 0) return -1;
    const float *embedding = llama_get_embeddings_seq(ctx, 0);
    if (!embedding) return -1;
    const int32_t size = llama_model_n_embd_out(model);
    for (int32_t i = 0; i < size; ++i) out[i] = embedding[i];
    return 1;
}
