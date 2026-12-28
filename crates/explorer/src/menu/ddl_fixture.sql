-- The caller sets a fresh schema as the only entry on search_path.
CREATE TABLE destino (id integer PRIMARY KEY);
CREATE TABLE videos (
    id bigint GENERATED ALWAYS AS IDENTITY (START WITH 123 CACHE 9) PRIMARY KEY,
    contador serial,
    destino integer,
    "Título'" text COLLATE "C" DEFAULT 'texto '' ; $oid' CONSTRAINT "título obrigatório" NOT NULL,
    tamanho int GENERATED ALWAYS AS (length("Título'")) STORED,
    dobro int GENERATED ALWAYS AS (destino * 2) VIRTUAL,
    CONSTRAINT positivo CHECK (destino > 0),
    CONSTRAINT chave UNIQUE (contador) WITH (fillfactor=80)
) WITH (fillfactor=70, toast.autovacuum_enabled=false);
ALTER TABLE videos ADD CONSTRAINT fk FOREIGN KEY (destino) REFERENCES destino ON DELETE CASCADE NOT VALID;
ALTER TABLE videos ADD CONSTRAINT minimo CHECK (contador >= 10) NOT VALID;
CREATE INDEX "índice" ON videos (lower("Título'")) WHERE destino > 1;
ALTER INDEX "índice" ALTER COLUMN 1 SET STATISTICS 33;
ALTER TABLE videos REPLICA IDENTITY USING INDEX chave;
ALTER TABLE videos ALTER COLUMN destino SET STATISTICS 42;
CREATE TRIGGER corrigir BEFORE UPDATE ON videos FOR EACH ROW EXECUTE FUNCTION suppress_redundant_updates_trigger();
ALTER TABLE videos ENABLE ALWAYS TRIGGER corrigir;
CREATE RULE cancelar AS ON DELETE TO videos DO INSTEAD NOTHING;
ALTER TABLE videos DISABLE RULE cancelar;
CREATE POLICY "restritiva" ON videos AS RESTRICTIVE FOR UPDATE TO PUBLIC USING (contador > 1) WITH CHECK (contador > 2);
ALTER TABLE videos ENABLE ROW LEVEL SECURITY;
ALTER TABLE videos FORCE ROW LEVEL SECURITY;
CREATE STATISTICS correlacao (dependencies) ON destino, contador FROM videos;
COMMENT ON STATISTICS correlacao IS 'estatísticas';
COMMENT ON TABLE videos IS 'texto '' $$ ; "';
COMMENT ON COLUMN videos."Título'" IS 'A''B';
COMMENT ON CONSTRAINT fk ON videos IS 'referência';
COMMENT ON CONSTRAINT chave ON videos IS 'única';
COMMENT ON CONSTRAINT "título obrigatório" ON videos IS 'nomeada';
COMMENT ON TRIGGER corrigir ON videos IS 'trigger';
COMMENT ON POLICY "restritiva" ON videos IS 'política';
COMMENT ON RULE cancelar ON videos IS 'regra';
COMMENT ON SEQUENCE videos_id_seq IS 'identidade';
GRANT SELECT ON videos TO PUBLIC;
GRANT UPDATE (destino) ON videos TO pg_read_all_data WITH GRANT OPTION;
GRANT USAGE ON SEQUENCE videos_id_seq, videos_contador_seq TO PUBLIC;

CREATE TABLE historico (id integer PRIMARY KEY, detalhe text NOT NULL, CHECK (id >= 0)) PARTITION BY RANGE (id);
CREATE TABLE h1 PARTITION OF historico FOR VALUES FROM (0) TO (100) PARTITION BY HASH (id);
CREATE TABLE h2 PARTITION OF h1 FOR VALUES WITH (modulus 2, remainder 0);
CREATE TABLE h3 PARTITION OF historico DEFAULT;
CREATE INDEX historico_detalhe ON historico (detalhe);
ALTER INDEX h2_detalhe_idx RENAME TO local_h2;
COMMENT ON INDEX local_h2 IS 'índice da folha';
CREATE TRIGGER t BEFORE UPDATE ON historico FOR EACH ROW EXECUTE FUNCTION suppress_redundant_updates_trigger();
CREATE VIEW vista WITH (security_barrier = true) AS SELECT id FROM destino WHERE id > 0 WITH LOCAL CHECK OPTION;
ALTER VIEW vista ALTER COLUMN id SET DEFAULT 9;
CREATE RULE cancelar AS ON DELETE TO vista DO INSTEAD NOTHING;
COMMENT ON COLUMN vista.id IS 'código';
GRANT SELECT ON vista TO PUBLIC;
CREATE MATERIALIZED VIEW resumo AS SELECT id FROM destino WITH NO DATA;
CREATE UNIQUE INDEX resumo_pk ON resumo (id);
COMMENT ON INDEX resumo_pk IS 'chave';
ALTER MATERIALIZED VIEW resumo ALTER COLUMN id SET STATISTICS 83;
CREATE TABLE privado (id int);
CREATE TABLE intervalos (periodo int4range, CONSTRAINT distintos EXCLUDE USING gist (periodo WITH &&));
CREATE TABLE vazia ();
CREATE TYPE par AS (chave integer, valor text);
CREATE TABLE tipada OF par;
CREATE TABLE herdada (descricao text DEFAULT 'ok') INHERITS (destino);
CREATE SEQUENCE sequencia AS integer INCREMENT BY -2 MINVALUE -100 START -40 CACHE 10 CYCLE;
GRANT USAGE ON SEQUENCE sequencia TO PUBLIC;
CREATE TYPE estado AS ENUM ('aberto', 'fechado', 'd''água');
COMMENT ON TYPE estado IS 'status';
CREATE DOMAIN codigo AS text DEFAULT 'abc' NOT NULL CHECK (length(value) > 1);
REVOKE USAGE ON DOMAIN codigo FROM PUBLIC;
CREATE AGGREGATE soma(ORDER BY int) (SFUNC = int4pl, STYPE = int, INITCOND = '0');
CREATE FUNCTION dobro(int) RETURNS int LANGUAGE sql IMMUTABLE AS $$ SELECT $1 * 2 $$;
REVOKE EXECUTE ON FUNCTION dobro(int) FROM PUBLIC;
CREATE PROCEDURE salvar(IN i int, OUT o int) LANGUAGE sql AS $$ SELECT $1 $$;
COMMENT ON PROCEDURE salvar(int) IS 'procedimento';
