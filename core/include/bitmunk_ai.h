#ifndef BITMUNK_AI_H
#define BITMUNK_AI_H

#include "bitmunk_core.h"

#ifdef __cplusplus
extern "C" {
#endif

/* ============================================================================
 * AI Primitives (decide<T>, answer<T>, batching, mocking)
 * ============================================================================ */

typedef struct BmDecisionResult {
    bool ok;
    int32_t choice_idx;
    double confidence;
    double expected;
    BmMap* probs;
    bool route_review;
    BmStr model_used;
    BmStr err_msg;
} BmDecisionResult;

typedef struct BmAnswerResult {
    bool ok;
    BmStr raw_text;
    BmStr model_used;
    BmStr err_msg;
} BmAnswerResult;

typedef struct BmDecisionQuestion {
    const BmTypeInfo* target_type;
    BmStr question;
    BmStr context;
} BmDecisionQuestion;

bool bm_ai_startup_check(BmStr* out_err);

BmDecisionResult bm_ai_decide(
    const BmTypeInfo* target_type,
    BmStr context,
    BmStr question
);

void bm_ai_decide_batch(
    const BmDecisionQuestion* questions,
    uint64_t count,
    BmDecisionResult* out_results
);

BmAnswerResult bm_ai_answer(
    const BmTypeInfo* target_type,
    BmStr context,
    BmStr prompt
);

void bm_ai_mock_begin(void);
void bm_ai_mock_register_decide(BmStr type_name, BmDecisionResult result);
void bm_ai_mock_register_answer(BmStr type_name, BmAnswerResult result);
void bm_ai_mock_end(void);

void bm_ai_decision_result_free(BmDecisionResult* res);
void bm_ai_answer_result_free(BmAnswerResult* res);

#ifdef __cplusplus
}
#endif

#endif /* BITMUNK_AI_H */
