use llama_cpp_2::DecodeError;
use llama_cpp_2::LlamaCppError;
use llama_cpp_2::context::params::LlamaContextParams;
use llama_cpp_2::llama_backend::LlamaBackend;
use llama_cpp_2::llama_batch::BatchAddError;
use llama_cpp_2::llama_batch::LlamaBatch;
use llama_cpp_2::model::LlamaModel;
use llama_cpp_2::model::params::LlamaModelParams;
use llama_cpp_2::sampling::LlamaSampler;
use llama_cpp_2::token::LlamaToken;
use llama_cpp_2::token::data::LlamaTokenData;
use llama_cpp_2::token::data_array::LlamaTokenDataArray;
use llama_cpp_2::token::logit_bias::LlamaLogitBias;
use llama_cpp_2::vocab::LlamaVocab;
use schemars::Schema;
use serde_json::Value;
use std::collections::HashMap;
use std::io::Write;
use std::num::NonZeroU32;
use std::path::Path;
use thiserror::Error;

use gbnf::{self, GrammarItem, NonTerminalSymbol, ProductionItem, RepetitionType, TerminalSymbol};
use serde::{Deserialize, Serialize};
use std::time::Instant;

/// Minimum interval between cumulative stats updates sent via the channel.
const STATS_UPDATE_INTERVAL_MS: u128 = 5_000;

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct TokenGenerationStats {
    pub prompt_tokens: usize,
    pub prompt_elapsed_ms: f64,
    pub injected_tokens: u64,
    pub injected_elapsed_ms: f64,
    pub sampled_tokens: u64,
    pub sampled_elapsed_ms: f64,
    pub forward_passes: u64,
}

impl TokenGenerationStats {
    pub fn new() -> Self {
        Self {
            prompt_tokens: 0,
            prompt_elapsed_ms: 0.0,
            injected_tokens: 0,
            injected_elapsed_ms: 0.0,
            sampled_tokens: 0,
            sampled_elapsed_ms: 0.0,
            forward_passes: 0,
        }
    }

    pub fn add(&mut self, other: &Self) {
        self.prompt_tokens += other.prompt_tokens;
        self.prompt_elapsed_ms += other.prompt_elapsed_ms;
        self.injected_tokens += other.injected_tokens;
        self.injected_elapsed_ms += other.injected_elapsed_ms;
        self.sampled_tokens += other.sampled_tokens;
        self.sampled_elapsed_ms += other.sampled_elapsed_ms;
        self.forward_passes += other.forward_passes;
    }

    pub fn prompt_tps(&self) -> f64 {
        if self.prompt_elapsed_ms == 0.0 {
            return 0.0;
        }
        self.prompt_tokens as f64 / (self.prompt_elapsed_ms / 1_000.0)
    }

    pub fn injected_tps(&self) -> f64 {
        if self.injected_elapsed_ms == 0.0 {
            return 0.0;
        }
        self.injected_tokens as f64 / (self.injected_elapsed_ms / 1_000.0)
    }

    pub fn sampled_tps(&self) -> f64 {
        if self.sampled_elapsed_ms == 0.0 {
            return 0.0;
        }
        self.sampled_tokens as f64 / (self.sampled_elapsed_ms / 1_000.0)
    }

    pub fn overall_tps(&self) -> f64 {
        let total_ms = self.injected_elapsed_ms + self.sampled_elapsed_ms;
        if total_ms == 0.0 {
            return 0.0;
        }
        (self.injected_tokens + self.sampled_tokens) as f64 / (total_ms / 1_000.0)
    }
}

fn gen_gbnf(schema: &schemars::Schema, eos_token: String) -> String {
    let js = &serde_json::to_string(schema.as_value()).unwrap();
    let mut gram = gbnf::Grammar::from_json_schema(js)
        .map_err(|err| {
            println!("{err}");
            err
        })
        .unwrap();
    for mut r in gram.items.iter_mut() {
        match &mut r {
            GrammarItem::LineBreak | GrammarItem::Comment(_) => {}
            GrammarItem::Rule(rule) => {
                if rule.lhs.name == "root"
                    && let Some(last_rule) = rule.rhs.items.last_mut()
                {
                    *last_rule = gbnf::ProductionItem::Terminal(
                        TerminalSymbol {
                            value: eos_token.clone(),
                        },
                        gbnf::RepetitionType::One,
                    );
                }
            }
        }
    }
    if let Some(p) = gram.recurring_items.get_mut(&NonTerminalSymbol {
        name: "ws".to_string(),
    }) && let Some(last_item) = p.items.last_mut()
        && let ProductionItem::CharacterSet(_, rep_type) = last_item
    {
        *rep_type = RepetitionType::One
    }
    gram.to_string()
}

fn collect_valid_tokens(data_array: &LlamaTokenDataArray) -> Vec<LlamaTokenData> {
    data_array
        .data
        .iter()
        .copied()
        .filter(|td| !td.logit().is_infinite())
        .collect()
}

/// Detokenize a single token into text.
///
/// Uses the incremental decoder so that UTF-8 sequences split across
/// multiple token pieces are decoded correctly.
fn token_piece(
    decoder: &mut encoding_rs::Decoder,
    vocab: &LlamaVocab,
    token: LlamaToken,
) -> String {
    let piece = vocab.token_to_piece(token, true, None);
    let mut out = String::new();
    let max_len = decoder.max_utf8_buffer_length(piece.len()).unwrap();
    out.reserve(max_len);
    let (result, _, _) = decoder.decode_to_string(&piece, &mut out, false);
    assert!(
        matches!(result, encoding_rs::CoderResult::InputEmpty),
        "UTF-8 decoder failed to consume the complete token piece"
    );
    out
}

/// Maps each possible first Unicode code point to the list of vocabulary
/// tokens that start with it.  Built once per model load.
pub struct FirstCharIndex {
    /// first Unicode char → tokens whose decoded piece starts with that char
    map: HashMap<char, Vec<LlamaToken>>,
    /// one representative token per first char, used for lightweight probing
    representatives: Vec<LlamaToken>,
}

fn build_first_char_index(model: &LlamaModel) -> FirstCharIndex {
    let vocab_size = model.n_vocab();
    let vocab = model.vocab();
    let mut map: HashMap<char, Vec<LlamaToken>> = HashMap::new();
    let mut reps: Vec<LlamaToken> = Vec::new();
    let mut seen_chars: std::collections::HashSet<char> = std::collections::HashSet::new();

    for i in 0..vocab_size {
        let tok = LlamaToken(i);
        let piece_bytes = vocab.token_to_piece(tok, true, None);
        let piece = String::from_utf8_lossy(&piece_bytes);
        let first = piece.chars().next();
        if let Some(c) = first {
            if seen_chars.insert(c) {
                let rep_tokens = vocab.tokenize(c.to_string().as_bytes(), false, false);
                if let Some(&rep) = rep_tokens.first() {
                    reps.push(rep);
                }
            }
            map.entry(c).or_default().push(tok);
        }
    }

    FirstCharIndex {
        map,
        representatives: reps,
    }
}

fn find_longest_prefix_token(
    valid_tokens: &[LlamaTokenData],
    model: &LlamaModel,
) -> Option<llama_cpp_2::token::LlamaToken> {
    let count = valid_tokens.len();
    if count == 0 {
        return None;
    }
    if count == 1 {
        return Some(valid_tokens[0].id());
    }
    if count > 20 {
        return None;
    }
    // Multiple valid tokens: check if they form a prefix chain
    let vocab = model.vocab();
    let mut token_pieces: Vec<(llama_cpp_2::token::LlamaToken, String)> = valid_tokens
        .iter()
        .map(|td| {
            let piece = vocab.token_to_piece(td.id(), true, None);
            (td.id(), String::from_utf8_lossy(&piece).into_owned())
        })
        .collect();
    token_pieces.sort_by(|a, b| b.1.len().cmp(&a.1.len()));
    let longest = token_pieces.first()?.0.clone();
    let longest_str = &token_pieces.first()?.1;
    let is_prefix_chain = token_pieces
        .iter()
        .skip(1)
        .all(|(_, s)| longest_str.starts_with(s));
    if is_prefix_chain { Some(longest) } else { None }
}

/// First-char probing: use a tiny array of representative tokens (one per
/// first Unicode char) to ask the grammar sampler which first chars are
/// valid.  If exactly one first char survives, build a filtered array of
/// all tokens with that first char and apply grammar again.
fn try_grammar_based_deterministic_inject(
    grammar_sampler: &mut LlamaSampler,
    index: &FirstCharIndex,
    model: &LlamaModel,
) -> Option<LlamaToken> {
    if index.representatives.is_empty() {
        return None;
    }

    let rep_data: Vec<LlamaTokenData> = index
        .representatives
        .iter()
        .map(|&t| LlamaTokenData::new(t, 0.0, 0.0))
        .collect();
    let mut rep_array = LlamaTokenDataArray::new(rep_data, false);

    grammar_sampler.apply(&mut rep_array);

    let valid_reps: Vec<LlamaToken> = rep_array
        .data
        .iter()
        .filter(|td| !td.logit().is_infinite())
        .map(|td| td.id())
        .collect();

    let n_valid = valid_reps.len();

    if n_valid == 0 {
        return None;
    }

    if n_valid > 1 {
        return None;
    }

    let winning_rep = valid_reps[0];

    let winning_char = index
        .map
        .iter()
        .find_map(|(&c, tokens)| tokens.iter().any(|t| *t == winning_rep).then_some(c))?;

    let candidate_tokens = index.map.get(&winning_char)?;

    if candidate_tokens.is_empty() {
        return None;
    }

    if candidate_tokens.len() == 1 {
        return Some(candidate_tokens[0]);
    }

    let narrowed_data: Vec<LlamaTokenData> = candidate_tokens
        .iter()
        .map(|&t| LlamaTokenData::new(t, 0.0, 0.0))
        .collect();
    let mut narrowed_array = LlamaTokenDataArray::new(narrowed_data, false);

    grammar_sampler.apply(&mut narrowed_array);

    let valid = collect_valid_tokens(&narrowed_array);
    find_longest_prefix_token(&valid, model)
}

#[derive(Debug, Error)]
pub enum ModelError {
    #[error(transparent)]
    FormatDeserializationError(#[from] serde_json::Error),
    #[error("Model has not been loaded!")]
    ModelNotLoaded,
    #[error(transparent)]
    LlamaCppError(#[from] LlamaCppError),
    #[error(transparent)]
    LlamaDecodeError(#[from] DecodeError),
    #[error(transparent)]
    LlamaBatchAddError(#[from] BatchAddError),
}

pub struct LLModelExtractor {
    backend: LlamaBackend,
    model: LlamaModel,
    ctx_params: LlamaContextParams,
    eos_string: String,
    first_char_index: FirstCharIndex,
}

impl LLModelExtractor {
    pub fn new(
        model_path: &Path,
        num_gpu_layers: usize,
        ctx_size_max: Option<u32>,
    ) -> Result<Self, ModelError> {
        let mut backend = LlamaBackend::init()?;
        backend.void_logs();
        let params = LlamaModelParams::default().with_n_gpu_layers(num_gpu_layers as u32);

        let model = LlamaModel::load_from_file(&backend, model_path, &params)
            .expect("unable to load model");

        let ctx_size = ctx_size_max
            .map(|s| std::cmp::min(s, model.n_ctx_train()))
            .unwrap_or(model.n_ctx_train());

        let threads = std::thread::available_parallelism()
            .map(|p| p.get() as u32)
            .unwrap_or(4);

        let ctx_params = LlamaContextParams::default()
            .with_n_ctx(Some(NonZeroU32::new(ctx_size).unwrap()))
            .with_n_threads(threads as i32)
            .with_n_threads_batch(threads as i32)
            .with_type_k(llama_cpp_2::context::params::KvCacheType::F16)
            .with_type_v(llama_cpp_2::context::params::KvCacheType::F16)
            .with_n_batch(2048)
            .with_n_ubatch(512);

        let vocab = model.vocab();
        let eos_string =
            String::from_utf8_lossy(&vocab.token_to_piece(vocab.eos(), true, None)).into_owned();

        let first_char_index = build_first_char_index(&model);

        Ok(Self {
            backend,
            model,
            ctx_params,
            eos_string,
            first_char_index,
        })
    }

    pub fn extract(
        &mut self,
        base_data: &Value,
        response_schema: &Schema,
        dry_run: bool,
        stats_tx: Option<std::sync::mpsc::SyncSender<TokenGenerationStats>>,
    ) -> Result<Value, ModelError> {
        let grammar = gen_gbnf(response_schema, self.eos_string.to_string());

        let vocab = self.model.vocab();
        let json_str_term_tokens = (0..self.model.n_vocab())
            .filter_map(|t| {
                let piece_bytes = vocab.token_to_piece(LlamaToken(t), true, None);
                let s = String::from_utf8_lossy(&piece_bytes);
                if s.trim().ends_with("\"") && !s.contains("\\") {
                    Some(LlamaToken(t))
                } else {
                    None
                }
            })
            .collect::<Vec<_>>();

        let json_term_token_biases = json_str_term_tokens
            .iter()
            .map(|t| {
                LlamaLogitBias::new(*t, 1.5) 
            })
            .collect::<Vec<_>>();

        let mut grammar_sampler = LlamaSampler::grammar(&self.model, &grammar, "root").unwrap();
        let gpu_filter_sampler = LlamaSampler::chain_simple([
            LlamaSampler::logit_bias(self.model.n_vocab(), &json_term_token_biases),
            LlamaSampler::min_p(0.01, 64),
        ]);
        let mut cpu_final_select = LlamaSampler::chain_simple([
            LlamaSampler::dry(&self.model, 2.5, 1.75, 2, -1, ["\"", ":", "\n", "{", "}"]),
            LlamaSampler::temp(0.075),
            LlamaSampler::dist(rand::random()),
            //LlamaSampler::greedy(),
        ]);

        let prompt = format!("{}\n", serde_json::to_string(base_data).unwrap());
        let mut ctx = self
            .model
            .new_context_with_samplers(
                &self.backend,
                self.ctx_params.clone(),
                [(0, gpu_filter_sampler)],
            )
            .expect("unable to create the llama_context");
        let tokens_list = self.model.vocab().tokenize(prompt.as_bytes(), true, false);
        let n_len = tokens_list.len() + 4096;

        let batch_chunk_size: usize = 512;
        let mut batch = LlamaBatch::new(batch_chunk_size, 1);

        let mut forward_passes = 0u64;
        let prompt_start = Instant::now();

        let last_index = tokens_list.len() as i32 - 1;
        for (batch_i, token_batch) in tokens_list.chunks(batch_chunk_size).enumerate() {
            batch.clear();
            for (i, token) in (0_usize..).zip(token_batch.into_iter()) {
                let is_last = (batch_i * batch_chunk_size + i) == last_index as usize;
                batch.add(
                    *token,
                    (batch_i * batch_chunk_size + i) as i32,
                    &[0],
                    is_last,
                )?;
            }
            ctx.decode(&mut batch)?;
            forward_passes += 1;
        }
        batch.clear();
        let prompt_elapsed_ms = prompt_start.elapsed().as_secs_f64() * 1_000.0;

        let mut decoder = encoding_rs::UTF_8.new_decoder();
        let mut n_cur = tokens_list.len() as i32;
        let mut output = String::with_capacity(4096);
        let mut injected_tokens = 0u64;
        let mut injected_elapsed_ms = 0.0f64;
        let mut sampled_tokens = 0u64;
        let mut sampled_elapsed_ms = 0.0f64;
        let mut stats = TokenGenerationStats {
            prompt_tokens: tokens_list.len(),
            prompt_elapsed_ms,
            injected_tokens: 0,
            injected_elapsed_ms: 0.0,
            sampled_tokens: 0,
            sampled_elapsed_ms: 0.0,
            forward_passes: 0,
        };

        let mut last_inject_substring: Option<String> = None;
        let mut stats_last_send = Instant::now();
        while n_cur as usize <= n_len {
            // Fast path: probe with first-char index (~50-500 tokens)
            let inject_start = Instant::now();
            if let Some(injected) = try_grammar_based_deterministic_inject(
                &mut grammar_sampler,
                &self.first_char_index,
                &self.model,
            ) {
                grammar_sampler.accept(injected);
                injected_tokens += 1;
                injected_elapsed_ms += inject_start.elapsed().as_secs_f64() * 1_000.0;

                if injected == self.model.vocab().eos() {
                    break;
                }

                let output_string = token_piece(&mut decoder, &self.model.vocab(), injected);
                if dry_run {
                    print!("{output_string}");
                    let _ = std::io::stdout().flush();
                }
                output.push_str(&output_string);
                if let Some(last_inject_substring) = &mut last_inject_substring {
                    last_inject_substring.push_str(&output_string);
                } else {
                    last_inject_substring = Some(output_string)
                }
            } else {
                // Decode batched deterministic tokens to advance context
                if let Some(last_inject_substring) = last_inject_substring.take() {
                    let tokens_list =
                        self.model
                            .vocab()
                            .tokenize(last_inject_substring.as_bytes(), false, false);
                    let last_index = tokens_list.len() as i32 - 1;
                    for (batch_i, token_batch) in tokens_list.chunks(batch_chunk_size).enumerate() {
                        batch.clear();
                        for (i, token) in (0_usize..).zip(token_batch.into_iter()) {
                            let is_last = (batch_i * batch_chunk_size + i) == last_index as usize;
                            batch.add(
                                *token,
                                n_cur,
                                &[0],
                                is_last,
                            )?;
                            n_cur += 1;
                        }
                        ctx.decode(&mut batch)?;
                        forward_passes += 1;
                    }
                    batch.clear();
                }
                // Check EOS from last decode
                if output.ends_with(&self.eos_string) {
                    break;
                }
                // Sample a non-deterministic token
                let sample_start = Instant::now();

                // copy gpu generated logits before first sampling avoid possible double app of dry …
                let mut token_data_array = ctx.token_data_array();

                let mut token = cpu_final_select.sample(&mut ctx, -1);

                let mut check_token =
                    LlamaTokenDataArray::new(vec![LlamaTokenData::new(token, 0., 0.)], true);
                grammar_sampler.apply(&mut check_token);

                if !check_token.data[0].logit().is_infinite() {
                    grammar_sampler.accept(token);
                } else {
                    grammar_sampler.apply(&mut token_data_array);
                    token = token_data_array.sample_token_greedy();
                    grammar_sampler.accept(token);
                }
                sampled_tokens += 1;
                sampled_elapsed_ms += sample_start.elapsed().as_secs_f64() * 1_000.0;

                if token == self.model.vocab().eos() {
                    break;
                }
                batch.add(token, n_cur, &[0], true)?;
                n_cur += 1;
                ctx.decode(&mut batch).expect("failed to eval");
                forward_passes += 1;
                batch.clear();

                let output_string = token_piece(&mut decoder, &self.model.vocab(), token);
                if dry_run {
                    print!("{output_string}");
                    let _ = std::io::stdout().flush();
                }
                output.push_str(&output_string);
            }
            if stats_tx.is_some()
                && stats_last_send.elapsed().as_millis() >= STATS_UPDATE_INTERVAL_MS
            {
                stats.injected_tokens = injected_tokens;
                stats.injected_elapsed_ms = injected_elapsed_ms;
                stats.sampled_tokens = sampled_tokens;
                stats.sampled_elapsed_ms = sampled_elapsed_ms;
                stats.forward_passes = forward_passes;
                let _ = stats_tx.as_ref().unwrap().send(stats.clone());
                stats_last_send = Instant::now();
            }
        }
        log::debug!(
            "extraction stats: forward_passes={} injected={} sampled={}",
            forward_passes, injected_tokens, sampled_tokens
        );
        log::debug!(
            "{output}"
        );

        // Send cumulative stats update after each sampled token
        if let Some(ref tx) = stats_tx {
            stats.injected_tokens = injected_tokens;
            stats.injected_elapsed_ms = injected_elapsed_ms;
            stats.sampled_tokens = sampled_tokens;
            stats.sampled_elapsed_ms = sampled_elapsed_ms;
            stats.forward_passes = forward_passes;
            let _ = tx.send(stats);
        }

        // remove eos token
        let output = output.replace(&self.eos_string, "");
        //println!("{output}");
        Ok(serde_json::from_str(&output)?)
    }
}
