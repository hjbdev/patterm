#include "llama.h"
#include "ggml-backend.h"
#include <stdio.h>
#include <stdlib.h>

// Keep version-specific struct layouts in the official header.
void spike_init(const char *lib_dir) {
    ggml_backend_load_all_from_path(lib_dir);
    llama_backend_init();
}

struct llama_model *spike_load(const char *path) {
    struct llama_model_params params = llama_model_default_params();
    params.n_gpu_layers = 0;
    params.load_mode = LLAMA_LOAD_MODE_MMAP;
    return llama_model_load_from_file(path, params);
}

struct llama_context *spike_context(struct llama_model *model, int length, int threads, bool flash_auto, bool sliding_window) {
    struct llama_context_params params = llama_context_default_params();
    params.n_ctx = length;
    params.n_batch = length + sliding_window;
    params.n_ubatch = params.n_batch;
    params.n_threads = threads;
    params.n_threads_batch = threads;
    params.embeddings = true;
    params.flash_attn_type = flash_auto ? LLAMA_FLASH_ATTN_TYPE_AUTO : LLAMA_FLASH_ATTN_TYPE_DISABLED;
    params.no_perf = true;
    params.swa_full = false;
    params.kv_unified = false;
    struct llama_context *ctx = llama_init_from_model(model, params);
    if (ctx) {
        fprintf(stderr, "Rust context: requested=%d actual=%u batch=%u ubatch=%u pooling=%d output=%d vocab=%d model_context=%d\n",
            length, llama_n_ctx(ctx), llama_n_batch(ctx), llama_n_ubatch(ctx), llama_pooling_type(ctx),
            llama_model_n_embd_out(model), llama_vocab_type(llama_model_get_vocab(model)), llama_model_n_ctx_train(model));
    }
    return ctx;
}

const float *spike_embed(struct llama_model *model, struct llama_context *ctx, const char *text, int bytes, int limit, int *used) {
    const struct llama_vocab *vocab = llama_model_get_vocab(model);
    // The full token count cannot be assumed from the context length.
    int count = llama_tokenize(vocab, text, bytes, NULL, 0, false, false);
    if (count >= 0) return NULL;
    llama_token *tokens = malloc(sizeof(*tokens) * (2 - (int64_t)count));
    if (!tokens) return NULL;
    count = llama_tokenize(vocab, text, bytes, tokens + 1, -count, false, false);
    if (count <= 0) {
        free(tokens);
        return NULL;
    }
    if (count > limit - 4) count = limit - 4;

    int start = 1;
    const enum llama_vocab_type type = llama_vocab_type(vocab);
    if (type != LLAMA_VOCAB_TYPE_BPE) {
        free(tokens);
        return NULL;
    }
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
    for (int i = 0; i < count; ++i) {
        batch.token[i] = tokens[start + i];
        batch.pos[i] = i;
        batch.n_seq_id[i] = 1;
        batch.seq_id[i][0] = 0;
        batch.logits[i] = i + 1 == count;
    }
    free(tokens);
    int status = llama_decode(ctx, batch);
    llama_batch_free(batch);
    if (status != 0) {
        fprintf(stderr, "llama_decode status %d\n", status);
        return NULL;
    }
    *used = count;
    return llama_get_embeddings_seq(ctx, 0);
}
