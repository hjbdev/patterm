use crate::{
    search::{self, ARTIFACTS, Case, HIDDEN_ROOT, Hits, Mode, ms},
    storage,
};
use anyhow::{Context, Result, ensure};
use sqlx::{AssertSqlSafe, Row, SqliteConnection};
use std::{collections::HashSet, fs, path::Path, time::Instant};
use tantivy::{
    Index, IndexReader, IndexWriter, TantivyDocument, Term,
    collector::{Count, DocSetCollector, TopDocs},
    query::{
        AllQuery, BooleanQuery, BoostQuery, EmptyQuery, Occur, PhrasePrefixQuery, PhraseQuery,
        Query, TermQuery,
    },
    schema::{
        FAST, Field, INDEXED, IndexRecordOption, STORED, STRING, Schema, TextFieldIndexing,
        TextOptions, Value,
    },
    snippet::SnippetGenerator,
    tokenizer::{
        AsciiFoldingFilter, Language, LowerCaser, SimpleTokenizer, Stemmer, TextAnalyzer,
        TokenStream,
    },
};

const POSITIONS: IndexRecordOption = IndexRecordOption::WithFreqsAndPositions;
const TOKENIZER: &str = "folded_english";
const CONTENT: [&str; 4] = ["kind", "owner_id", "title", "body"];

pub struct Sidecar {
    index: Index,
    pub reader: IndexReader,
    writer: IndexWriter<TantivyDocument>,
    stored: bool,
    dir: std::path::PathBuf,
}

fn analyzer() -> TextAnalyzer {
    TextAnalyzer::builder(SimpleTokenizer::default())
        .filter(LowerCaser)
        .filter(AsciiFoldingFilter)
        .filter(Stemmer::new(Language::English))
        .build()
}

impl Sidecar {
    fn open(index: Index, dir: &Path, stored: bool) -> Result<Self> {
        index.tokenizers().register(TOKENIZER, analyzer());
        let reader = index.reader()?;
        let writer = index.writer_with_num_threads(2, 96_000_000)?;
        Ok(Self {
            index,
            reader,
            writer,
            stored,
            dir: dir.to_owned(),
        })
    }

    fn field(&self, name: &str) -> Field {
        self.index.schema().get_field(name).unwrap()
    }

    fn add(&self, row: &sqlx::sqlite::SqliteRow) -> Result<()> {
        let rowid: i64 = row.get("rowid");
        let mut doc = TantivyDocument::new();
        doc.add_i64(self.field("rowid"), rowid);
        doc.add_text(self.field("cid"), row.get::<&str, _>("conversation_id"));
        doc.add_text(self.field("owner_exact"), row.get::<&str, _>("owner_id"));
        doc.add_text(self.field("kind_exact"), row.get::<&str, _>("kind"));
        doc.add_text(self.field("provider"), row.get::<&str, _>("provider"));
        doc.add_text(
            self.field("conv_allowed"),
            if row.get::<bool, _>("hidden_root") {
                "0"
            } else {
                "1"
            },
        );
        if let Some(project) = row.get::<Option<&str>, _>("project_id") {
            doc.add_text(self.field("project"), project);
        }
        for col in CONTENT {
            doc.add_text(self.field(col), row.get::<&str, _>(col));
        }
        self.writer.add_document(doc)?;
        Ok(())
    }

    async fn batch(&self, db: &mut SqliteConnection, ids: &[i64]) -> Result<()> {
        if let (Some(first), Some(last)) = (ids.first(), ids.last()) {
            let rows=sqlx::query(AssertSqlSafe(format!("SELECT a.*,c.provider,({HIDDEN_ROOT}
                   OR (a.rowid<0 AND NOT EXISTS(SELECT 1 FROM conversation_messages m WHERE m.conversation_id=c.id))) AS hidden_root
                FROM {ARTIFACTS} a JOIN conversations c ON c.id=a.conversation_id WHERE a.rowid BETWEEN ? AND ? ORDER BY a.rowid")))
                .bind(first).bind(last).fetch_all(db).await?;
            for row in rows {
                if ids.binary_search(&row.get("rowid")).is_ok() {
                    self.add(&row)?;
                }
            }
        }
        Ok(())
    }

    pub async fn build(
        db: &mut SqliteConnection,
        dir: &Path,
        name: &str,
        stored: bool,
    ) -> Result<Self> {
        let t = Instant::now();
        fs::create_dir(dir)?;
        let mut schema = Schema::builder();
        let text = TextOptions::default().set_indexing_options(
            TextFieldIndexing::default()
                .set_tokenizer(TOKENIZER)
                .set_index_option(POSITIONS),
        );
        schema.add_i64_field("rowid", INDEXED | FAST);
        schema.add_text_field("cid", STRING | FAST);
        for col in [
            "owner_exact",
            "kind_exact",
            "provider",
            "project",
            "conv_allowed",
        ] {
            schema.add_text_field(col, STRING);
        }
        for col in CONTENT {
            schema.add_text_field(
                col,
                if stored && matches!(col, "title" | "body") {
                    text.clone() | STORED
                } else {
                    text.clone()
                },
            );
        }
        let mut this = Self::open(Index::create_in_dir(dir, schema.build())?, dir, stored)?;
        let mut after = i64::MIN;
        let mut docs = 0;
        loop {
            let ids: Vec<i64> = sqlx::query_scalar(AssertSqlSafe(format!(
                "SELECT rowid FROM {ARTIFACTS} WHERE rowid>? ORDER BY rowid LIMIT 500"
            )))
            .bind(after)
            .fetch_all(&mut *db)
            .await?;
            let Some(end) = ids.last().copied() else {
                break;
            };
            this.batch(db, &ids).await?;
            after = end;
            docs += ids.len();
        }
        let add = ms(t);
        let t = Instant::now();
        this.commit(0)?;
        let commit = ms(t);
        let t = Instant::now();
        let index = this.index.clone();
        this.writer.wait_merging_threads()?;
        let this = Self::open(index, dir, stored)?;
        ensure!(
            this.reader.searcher().num_docs() == docs as u64,
            "Tantivy count differs"
        );
        println!(
            "tantivy_build {name} docs {docs} insert_ms {add:.3} commit_ms {commit:.3} merge_reopen_ms {:.3} index_B {}",
            ms(t),
            storage::bytes(dir)
        );
        Ok(this)
    }

    fn commit(&mut self, seq: i64) -> Result<()> {
        let mut prepared = self.writer.prepare_commit()?;
        prepared.set_payload(&seq.to_string());
        prepared.commit()?;
        self.reader.reload()?;
        Ok(())
    }

    fn query(&self, case: &Case) -> Box<dyn Query> {
        let mut and = Vec::new();
        let mut tokenizer = analyzer();
        let conv = case.mode == Mode::Conversation;
        for (atom, prefix) in case.atoms() {
            let mut stream = tokenizer.token_stream(atom);
            let mut tokens = Vec::new();
            while let Some(token) = stream.next() {
                tokens.push(token.text.clone());
            }
            if tokens.is_empty() {
                return Box::new(EmptyQuery);
            }
            let mut or = Vec::new();
            for col in CONTENT {
                let field = self.field(col);
                let terms = tokens
                    .iter()
                    .map(|token| Term::from_field_text(field, token))
                    .collect::<Vec<_>>();
                let query: Box<dyn Query> = if prefix {
                    let mut query = PhrasePrefixQuery::new(terms);
                    query.set_max_expansions(4096);
                    Box::new(query)
                } else if terms.len() > 1 {
                    Box::new(PhraseQuery::new(terms))
                } else {
                    Box::new(TermQuery::new(terms[0].clone(), POSITIONS))
                };
                let boost = if conv {
                    match col {
                        "title" => 4.,
                        "body" => 1.,
                        _ => 0.,
                    }
                } else {
                    1.
                };
                or.push((
                    Occur::Should,
                    Box::new(BoostQuery::new(query, boost)) as Box<dyn Query>,
                ));
            }
            and.push((
                Occur::Must,
                Box::new(BooleanQuery::new(or)) as Box<dyn Query>,
            ));
        }
        for (key, value) in [
            ("project", case.project.as_deref()),
            ("provider", case.provider.as_deref()),
            ("kind_exact", case.kind),
            ("owner_exact", case.owner.as_deref()),
            ("conv_allowed", conv.then_some("1")),
        ] {
            if let Some(value) = value {
                and.push((
                    Occur::Must,
                    Box::new(BoostQuery::new(
                        Box::new(TermQuery::new(
                            Term::from_field_text(self.field(key), value),
                            IndexRecordOption::Basic,
                        )),
                        0.,
                    )),
                ));
            }
        }
        if and.is_empty() {
            return Box::new(AllQuery);
        }
        Box::new(BooleanQuery::new(and))
    }

    pub async fn search(&self, db: &mut SqliteConnection, case: &Case) -> Result<Hits> {
        let query = self.query(case);
        let searcher = self.reader.searcher();
        let conv = case.mode == Mode::Conversation;
        let mut generator = SnippetGenerator::create(&searcher, &*query, self.field("body"))?;
        generator.set_max_num_chars(160);
        let mut offset = 0;
        let mut hits = Vec::new();
        let mut seen = HashSet::new();
        let rowids = searcher
            .segment_readers()
            .iter()
            .map(|r| r.fast_fields().i64("rowid"))
            .collect::<tantivy::Result<Vec<_>>>()?;
        let cids = searcher
            .segment_readers()
            .iter()
            .map(|r| r.fast_fields().str("cid"))
            .collect::<tantivy::Result<Vec<_>>>()?;
        loop {
            let window = if conv { 128 } else { 20 };
            let top = searcher.search(
                &*query,
                &TopDocs::with_limit(window)
                    .and_offset(offset)
                    .order_by_score(),
            )?;
            let complete = top.len() < window;
            offset += top.len();
            for (_, address) in top {
                let segment = address.segment_ord as usize;
                let id = rowids[segment]
                    .first(address.doc_id)
                    .context("fast rowid")?;
                let key = if conv {
                    let column = cids[segment].as_ref().context("cid column")?;
                    let ord = column.term_ords(address.doc_id).next().context("cid ord")?;
                    let mut cid = String::new();
                    column.ord_to_str(ord, &mut cid)?;
                    if !seen.insert(cid.clone()) {
                        continue;
                    }
                    cid
                } else {
                    id.to_string()
                };
                let snippet = if conv {
                    search::conversation_preview(db, id, true, case).await?
                } else {
                    let body: String = if self.stored {
                        let doc: TantivyDocument = searcher.doc(address)?;
                        doc.get_first(self.field("body"))
                            .and_then(|v| v.as_str())
                            .unwrap_or_default()
                            .into()
                    } else {
                        sqlx::query_scalar(AssertSqlSafe(format!(
                            "SELECT body FROM {ARTIFACTS} WHERE rowid=?"
                        )))
                        .bind(id)
                        .fetch_one(&mut *db)
                        .await?
                    };
                    let snippet = generator.snippet(&body);
                    render_snippet(&snippet)
                };
                hits.push((key, snippet, id));
                if hits.len() == 20 {
                    return Ok(hits);
                }
            }
            if complete || !conv {
                return Ok(hits);
            }
        }
    }

    pub fn matching_docs(&self, case: &Case) -> Result<HashSet<i64>> {
        let searcher = self.reader.searcher();
        let rowids = searcher
            .segment_readers()
            .iter()
            .map(|r| r.fast_fields().i64("rowid"))
            .collect::<tantivy::Result<Vec<_>>>()?;
        searcher
            .search(&*self.query(case), &DocSetCollector)?
            .into_iter()
            .map(|address| {
                rowids[address.segment_ord as usize]
                    .first(address.doc_id)
                    .context("fast rowid")
            })
            .collect()
    }

    pub fn doc_matches(&self, case: &Case, rowid: i64) -> Result<bool> {
        let doc = TermQuery::new(
            Term::from_field_i64(self.field("rowid"), rowid),
            IndexRecordOption::Basic,
        );
        let query = BooleanQuery::new(vec![
            (Occur::Must, self.query(case)),
            (Occur::Must, Box::new(doc)),
        ]);
        Ok(self.reader.searcher().search(&query, &Count)? != 0)
    }

    // SQLite is committed before this function. Its append-only outbox row is the
    // authoritative operation, and each Tantivy commit records the applied seq.
    pub async fn replay(
        &mut self,
        db: &mut SqliteConnection,
        acknowledge: bool,
    ) -> Result<(f64, f64, usize)> {
        let t = Instant::now();
        let applied = self
            .index
            .load_metas()?
            .payload
            .context("commit payload")?
            .parse::<i64>()?;
        let rows: Vec<(i64, i64)> = sqlx::query_as(
            "SELECT seq,doc FROM history_search_outbox WHERE seq>? ORDER BY seq LIMIT 2048",
        )
        .bind(applied)
        .fetch_all(&mut *db)
        .await?;
        let ids = rows
            .iter()
            .map(|(_, doc)| *doc)
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .collect::<Vec<_>>();
        let mut commit = 0.;
        let mut seq = applied;
        if let Some((id, _)) = rows.last() {
            seq = *id;
            for rowid in &ids {
                self.writer
                    .delete_term(Term::from_field_i64(self.field("rowid"), *rowid));
            }
            self.batch(db, &ids).await?;
            let t = Instant::now();
            self.commit(seq)?;
            commit = ms(t);
        }
        let total = ms(t);
        if acknowledge {
            sqlx::query("DELETE FROM history_search_outbox WHERE seq<=?")
                .bind(seq)
                .execute(db)
                .await?;
        }
        Ok((total - commit, commit, ids.len()))
    }
}

fn render_snippet(snippet: &tantivy::snippet::Snippet) -> String {
    let text = snippet.fragment();
    if snippet.highlighted().is_empty() {
        return String::new();
    }
    let mut result = String::new();
    let mut from = 0;
    for range in snippet.highlighted() {
        result.push_str(&text[from..range.start]);
        result.push('[');
        result.push_str(&text[range.clone()]);
        result.push(']');
        from = range.end;
    }
    result.push_str(&text[from..]);
    result
}

impl Sidecar {
    pub fn reopen(dir: &Path) -> Result<Self> {
        Self::open(Index::open_in_dir(dir)?, dir, false)
    }

    pub fn verify_reopened(&self, count: u64) -> Result<()> {
        let index = Index::open_in_dir(&self.dir)?;
        let reader: IndexReader = index.reader()?;
        ensure!(
            reader.searcher().num_docs() == count,
            "reader reopened at wrong committed count"
        );
        Ok(())
    }

    pub fn finish(self) -> Result<()> {
        self.writer.wait_merging_threads()?;
        Ok(())
    }
}
