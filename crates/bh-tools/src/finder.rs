use std::{
    collections::{HashMap, HashSet},
    sync::LazyLock,
};

use bh_types::ToolSpec;

const MAX_FOUND: usize = 12;
const KEEP_SHARE: f64 = 0.34;
const NAME_WEIGHT: f64 = 3.0;
const KEYWORD_WEIGHT: f64 = 3.0;
const TEXT_WEIGHT: f64 = 1.0;
const STEM_MIN: usize = 4;

const IGNORED: &str = "a about after again all also an and any anything are as at be because been before but by can could do does done everywhere file files find for from get give go has have help here how i if in into is it its just like look make many me my need new next no not now of on one only or other our out over please project same see she should show so some such tell text than that the their them then there these they this those time to too up use used uses using very want was way we what when where which while who why will with work would you your line lines code change changed check \
ama artik ayni bana bence beni bir biraz birkac boyle bu bul bunda bundan bunu bunun burada buraya cok da daha de den diye durum en et falan gibi gore hangi hem hep hepsi hepsini her hic icin icinde ile ilgili ise istiyorum iyi kadar ki kim kod lazim lutfen mi misin mu musun nasil ne neden nerede nereye niye o olan olarak olsun ona onu onun orada oyle sen senin sey simdi sonra su sunu suradaki tamam tek tum var ve veya ya yap yapabilir yapalim yeni yok";

const KEYWORDS: &[(&str, &str)] = &[
    ("agent_manage", "subagent child agent role team"),
    ("android", "android phone emulator adb apk logcat mobile"),
    ("app_history", "barry undo setting"),
    (
        "app_settings",
        "barry setting preference theme default model configure",
    ),
    ("ast_replace", "syntax node structural rewrite codemod"),
    ("ast_search", "syntax node structural pattern"),
    (
        "audio_capture",
        "record microphone sound transcribe speech dictation",
    ),
    ("audio_inspect", "sound loudness duration volume silence"),
    ("audio_transform", "sound mp3 wav trim normalize"),
    (
        "automation",
        "schedule scheduled recurring daily weekly every morning evening night hourly cron remind later",
    ),
    (
        "benchmark",
        "performance speed faster slower measure timing profile profiler hot leak memory grow",
    ),
    ("browser_inspect", "browser website page screenshot"),
    ("browser_interact", "browser website click fill form"),
    (
        "browser_session",
        "browser website open visit url localhost",
    ),
    (
        "calculate",
        "math arithmetic percent date days unit convert color contrast cron version",
    ),
    ("checkpoint", "snapshot restore backup rollback"),
    (
        "code_analysis",
        "impact dependency graph unused dead duplicate architecture structure map",
    ),
    (
        "code_docs",
        "architecture diagram mermaid documentation reference openapi swagger client sdk generate",
    ),
    (
        "code_measure",
        "complexity circular import cycle untested coverage percent",
    ),
    ("code_metrics", "coverage diagnostics compare report"),
    ("code_mode", "batch loop many calls script"),
    ("code_review", "review verify regression contract"),
    (
        "code_scan",
        "secret leaked credential password key injection vulnerability security swallowed todo leftover",
    ),
    ("code_trace", "data flow trace execution variable"),
    (
        "computer_access",
        "accessibility screen reader nvda tab order",
    ),
    (
        "computer_input",
        "desktop window click type press key mouse",
    ),
    (
        "computer_inspect",
        "desktop window screenshot screen record recording gif video",
    ),
    ("context_pack", "related relevant understand explore"),
    ("conversation", "previous earlier chat history conversation"),
    ("data_json", "json yaml toml convert validate schema query"),
    (
        "data_table",
        "csv tsv jsonl table column row group join filter sort pivot parquet chart graph plot pie bar fake mock seed",
    ),
    (
        "database",
        "sql sqlite postgres postgresql query table schema select mysql mariadb diagram er relation",
    ),
    (
        "debugger",
        "debug breakpoint step variable stack pause inspect crash",
    ),
    ("delivery", "send export share publish download artifact"),
    (
        "deps_update",
        "outdated dependency package upgrade update version",
    ),
    ("docker", "docker container image compose"),
    (
        "edit_symbol",
        "function method declaration rename move replace insert",
    ),
    ("execute", "javascript node run snippet"),
    (
        "file_change",
        "replace many rename copy move delete zip unzip bulk everywhere conflict",
    ),
    ("file_inspect", "hash checksum size compare"),
    ("file_peek", "tail hex binary archive zip image dimensions"),
    (
        "file_scan",
        "duplicate identical large size encoding disk space",
    ),
    ("game", "nvgt bgt game compile launch"),
    (
        "generate_image",
        "image picture draw drawing illustration logo create generate",
    ),
    ("generate_video", "video clip animation create generate"),
    ("git_add", "git stage staging hunk partial"),
    ("git_commit", "git commit save changes"),
    (
        "git_compare",
        "git branch compare conflict merge big release note",
    ),
    (
        "git_history",
        "git owner author hotspot blame bisect history who when broke regression introduced",
    ),
    (
        "git_inspect",
        "git log blame author status branch tag stash",
    ),
    ("git_sync", "git push pull fetch upload remote"),
    (
        "git_workspace",
        "git checkout switch branch stash init hunk partial delete",
    ),
    ("git_worktree", "git worktree parallel"),
    (
        "github_actions",
        "github ci workflow run failed build pipeline",
    ),
    ("github_issue", "github issue bug report ticket"),
    (
        "github_pr",
        "github pull request pr review merge comment reply thread",
    ),
    ("github_release", "github release publish version tag"),
    ("github_repo", "github repository"),
    ("github_schedule", "github workflow schedule cron"),
    (
        "image_transform",
        "image picture resize crop convert compare png jpg webp ocr text read recognize",
    ),
    ("instructions", "rule standing agents remember always"),
    (
        "log_analyze",
        "log error warning slow gap pattern exception",
    ),
    (
        "lsp_edit",
        "rename symbol function variable format everywhere",
    ),
    ("lsp_hierarchy", "caller callee inheritance subclass"),
    ("lsp_inspect", "diagnostic error warning type"),
    ("lsp_symbol", "definition reference usage declaration hover"),
    ("mcp_catalog", "mcp resource prompt"),
    ("mcp_connection", "mcp server connect install"),
    (
        "media",
        "show view display play image picture photo screenshot video audio sound music",
    ),
    ("memory", "remember forget note save recall preference"),
    ("model_provider", "provider api local model ollama endpoint"),
    ("notebook_edit", "jupyter notebook ipynb cell"),
    ("notify_user", "notify notification alert tell finished"),
    (
        "office_file",
        "excel xlsx word docx powerpoint pptx spreadsheet pdf document office sheet report write",
    ),
    (
        "package_info",
        "package dependency outdated vulnerability vulnerable version latest npm crate pypi licence license changelog breaking migrate guide",
    ),
    ("plugin", "plugin skill extension connector install"),
    ("process", "process running task memory cpu"),
    (
        "project_audit",
        "unused dependency route translation accessibility env ci",
    ),
    ("read_document", "pdf document"),
    ("read_external", "outside external folder"),
    ("remote_host", "ssh scp remote server host deploy"),
    (
        "runtime_info",
        "clock current time date context token remaining",
    ),
    ("session_manage", "conversation session rename move"),
    ("settings_profile", "profile setting preset"),
    ("skill_manage", "skill create"),
    ("slash_command", "slash command shortcut"),
    (
        "system_info",
        "port process kill program installed path environment disk memory free listen",
    ),
    ("terminal", "interactive terminal repl prompt menu ssh"),
    (
        "text_tool",
        "encode decode base64 regex case slug convert extract text",
    ),
    ("tracker", "task dependency plan backlog"),
    (
        "web_inspect",
        "http request api header status link rss feed endpoint speed load slow uptime down watch save collection",
    ),
    ("web_page", "documentation article page read url"),
    ("web_query", "internet web google news search latest"),
    ("websocket_monitor", "websocket socket live message"),
    ("workflow_run", "workflow coordinate agents parallel"),
];

const TURKISH: &str = "acik=open ac!=open acar=open ag!=network agac=tree akis=flow alarm=alert altyazi=transcribe ana!=main anahtar=key secret animasyon=animation arama=search araya=insert araci=tool arac=tool arkaplan=background arsiv=archive zip asama=step ayar=setting ayikla=extract bagimlilik=dependency baglan=connect baglanti=connection link bagli=connected bas!=press basarisiz=failed baski=print bellek=memory belge=document belgele=documentation bicim=format bildir=notify bildirim=notification birim=unit birlestir=merge join boyut=size bozul=regression buyuk=large calistir=run calisma=run cagir=caller cagri=caller ceviri=translation cizim=drawing ciz!=draw cevir=convert cozunurluk=resize coz!=resolve dal!=branch dali=branch degisken=variable denetle=audit derle=compile build desen=pattern dikte=dictation dinle=play sound dizin=directory dogrula=validate verify dolar=currency dosyalar=files durak=breakpoint durdur=stop kill duvar=wall duzenle=edit ekran=screen screenshot ekrangoruntu=screenshot ekle!=add eklenti=plugin eksik=missing engelli=accessibility erisilebilir=accessibility eski=outdated old eslesme=match esles=match etiket=tag fark=diff compare fonksiyon=function symbol formul=math fotograf=photo picture gecmis=history gecikme=slow gonder=push send gorev=task gorsel=image picture goruntu=screenshot image goruntule=view display goster=show view grafik=chart graph grupla=group guncelle=update guvenlik=security vulnerability gunluk!=daily log gunlug=log hafiza=memory hata=error bug hatirla=remember hatirlat=remind schedule hesapla=calculate math hiz=speed performance hizlandir=faster performance ice=import icerik=content imza=signature indir=download internet=internet web isim=name ismi=name istatistik=statistics istek=request izle=monitor izin=permission kalite=quality kapat=close kapla=cover kapsam=coverage karakter=encoding karmasik=complexity karsilastir=compare kaydet=save kayit=record log kaynak=resource kes!=trim kesme=breakpoint kirik=broken kirp=crop trim klasor=folder directory klavye=key kopya=duplicate copy kopyala=copy kullanilmayan=unused kullanim=usage kural=rule kur!=install kurulum=install kutuphane=package dependency link=link lisans=license liste=list mail=email masaustu=desktop mikrofon=microphone record model=model muzik=music sound ayni=duplicate nokta=point not!=note olay=event olustur=create generate ornek=example oturum=session conversation oynat=play ozet=summary paket=package dependency para!=currency parola=password secret paylas=share performans=performance port!=port program=program proje=project resim=image picture resmi=image picture resmini=image picture renk=color rol!=role ruh=mood sabah=morning schedule saat=time clock sakla=save sahib=owner sahip=owner blame satir=row line sayfa=page website say!=count sema=schema ses!=sound audio sesi=sound audio sesli=audio speech sifre=password secret sil!=delete silin=delete simge=icon sinif=class sirala=sort site=website siz!=leaked sizdir=leaked sizmis=leaked sohbet=conversation chat sorgu=query sorgula=query sorun=issue bug surec=process surum=version release sutun=column szamanla=schedule tablo=table table tamamla=complete tara!=scan tarayici=browser website tarih=date tasi=move tekrar=duplicate recurring tekrarlayan=duplicate recurring temizle=clean test=test ucus=flight unut=forget uretim=production uret=generate create uygulama=app program uyari=warning uzak=remote varlik=asset veri=data veritaban=database sql query video=video yavas=slow performance yaz!=write yazi=text yazim=spelling yedek=backup snapshot yenile=refresh yerel=local yeniden=again yinelenen=duplicate yorum=comment yukle=install push yukselt=upgrade update zafiyet=vulnerability zamanla=schedule zip=zip archive paralel=parallel dagit=deploy ajan=agent alt=child adini=rename name adlandir=rename cop=trash sunucu=server cekirdek=kernel tikla=click sozdizim=syntax haber=news sikistir=zip archive cakisma=conflict calisan=running cekme=pull push=push commit=commit kaldir=remove haftalik=weekly saatlik=hourly aksam=evening schedule gece=night schedule her_gun=daily acigi=vulnerability acik_kapi=vulnerability gorunmeyen=hidden cizgi=line logo=logo image draw telefon=phone android konteyner=container docker kapsayici=container docker mimari=architecture sunum=powerpoint sahte=fake sizinti=leak sizint=leak bozan=broke bozdu=broke boz!=broke parca=hunk yanitla=reply cevapla=reply yavasla=slow cokme=crash down belgesi=document istemci=client diyagram=diagram grafig=chart graph tasima=migrate gecis=migrate rehber=guide ses_kayd=record";

const PHRASES: &[(&str, &str)] = &[
    ("hata ayikla", "debug"),
    ("ekran okuyucu", "accessibility"),
    ("ekran goruntu", "screenshot"),
    ("cekme istegi", "pull request"),
    ("kesme nokta", "breakpoint"),
    ("surum not", "release"),
    ("geri al", "undo restore"),
    ("yan yana", "compare"),
    ("bellek sizint", "memory leak"),
    ("ekran kayd", "screen recording"),
    ("resimdeki yazi", "ocr"),
    ("hatayi getiren", "bisect broke"),
];

static IGNORED_SET: LazyLock<HashSet<&'static str>> =
    LazyLock::new(|| IGNORED.split_whitespace().collect());

struct Translation {
    stem: &'static str,
    whole: bool,
    means: Vec<&'static str>,
}

static TRANSLATIONS: LazyLock<Vec<Translation>> = LazyLock::new(|| {
    let mut list: Vec<Translation> = Vec::new();
    for word in TURKISH.split_whitespace() {
        if let Some((stem, first)) = word.split_once('=') {
            list.push(Translation {
                stem: stem.trim_end_matches('!'),
                whole: stem.ends_with('!'),
                means: vec![first],
            });
        } else if let Some(last) = list.last_mut() {
            last.means.push(word);
        }
    }
    list.sort_by_key(|entry| std::cmp::Reverse(entry.stem.len()));
    list
});

pub(crate) fn fold(text: &str) -> String {
    text.chars()
        .flat_map(char::to_lowercase)
        .filter_map(|letter| match letter {
            'ı' | 'î' => Some('i'),
            'ş' => Some('s'),
            'ğ' => Some('g'),
            'ç' => Some('c'),
            'ö' => Some('o'),
            'ü' | 'û' => Some('u'),
            'â' => Some('a'),
            '\u{307}' => None,
            other => Some(other),
        })
        .collect()
}

fn stem(word: &str) -> String {
    let cut = |ending: &str| {
        word.strip_suffix(ending)
            .filter(|rest| rest.len() >= STEM_MIN)
    };
    if let Some(rest) = cut("ies") {
        return format!("{rest}y");
    }
    for ending in ["ing", "ed"] {
        if let Some(rest) = cut(ending) {
            let doubled = rest.len() > STEM_MIN
                && rest.as_bytes()[rest.len() - 1] == rest.as_bytes()[rest.len() - 2]
                && !rest.ends_with("ss")
                && !rest.ends_with("ll");
            return if doubled {
                rest[..rest.len() - 1].to_owned()
            } else {
                rest.trim_end_matches('e').to_owned()
            };
        }
    }
    let base = if word.ends_with("ss") || word.len() < STEM_MIN {
        word
    } else {
        word.strip_suffix('s').unwrap_or(word)
    };
    if base.len() > STEM_MIN {
        base.trim_end_matches('e').to_owned()
    } else {
        base.to_owned()
    }
}

fn words(text: &str) -> impl Iterator<Item = String> {
    fold(text)
        .split(|letter: char| !letter.is_alphanumeric())
        .filter(|word| word.chars().count() >= 2)
        .map(str::to_owned)
        .collect::<Vec<_>>()
        .into_iter()
}

fn translated(word: &str) -> Option<&'static Translation> {
    TRANSLATIONS.iter().find(|entry| {
        if entry.whole || entry.stem.len() < STEM_MIN {
            word == entry.stem
        } else {
            word.starts_with(entry.stem)
        }
    })
}

fn wanted(text: &str) -> HashSet<String> {
    let mut found = HashSet::new();
    let mut text = fold(text);
    for (phrase, meaning) in PHRASES {
        text = text.replace(phrase, &format!(" {meaning} "));
    }
    for word in words(&text) {
        if let Some(entry) = translated(&word) {
            found.extend(entry.means.iter().map(|word| stem(word)));
        } else if !IGNORED_SET.contains(word.as_str()) {
            found.insert(stem(&word));
        }
    }
    found
}

struct Entry<'a> {
    tool: &'a ToolSpec,
    weights: HashMap<String, f64>,
}

fn entry(tool: &ToolSpec) -> Entry<'_> {
    let mut weights: HashMap<String, f64> = HashMap::new();
    let mut add = |text: &str, weight: f64| {
        for word in words(text) {
            let kept = weights.entry(stem(&word)).or_default();
            *kept = kept.max(weight);
        }
    };
    add(&tool.description, TEXT_WEIGHT);
    let schema: serde_json::Value =
        serde_json::from_str(tool.input_schema.get()).unwrap_or_default();
    for field in ["action", "sub_action"] {
        for action in schema["properties"][field]["enum"]
            .as_array()
            .into_iter()
            .flatten()
        {
            add(action.as_str().unwrap_or_default(), NAME_WEIGHT * 0.6);
        }
    }
    if let Some((_, keywords)) = KEYWORDS.iter().find(|(name, _)| *name == tool.name) {
        add(keywords, KEYWORD_WEIGHT);
    }
    add(&tool.name, NAME_WEIGHT);
    Entry { tool, weights }
}

pub fn ranked<'a>(catalog: &'a [ToolSpec], request: &str) -> Vec<(f64, &'a ToolSpec)> {
    rank(catalog, &wanted(request))
}

#[allow(clippy::cast_precision_loss)]
fn rank<'a>(catalog: &'a [ToolSpec], wanted: &HashSet<String>) -> Vec<(f64, &'a ToolSpec)> {
    if wanted.is_empty() {
        return Vec::new();
    }
    let entries: Vec<Entry<'_>> = catalog.iter().map(entry).collect();
    let total = entries.len() as f64;
    let rarity: HashMap<&str, f64> = wanted
        .iter()
        .map(|word| {
            let holders = entries
                .iter()
                .filter(|entry| entry.weights.contains_key(word))
                .count() as f64;
            (word.as_str(), (1.0 + total / (1.0 + holders)).ln())
        })
        .collect();
    let mut found: Vec<(f64, &ToolSpec)> = entries
        .iter()
        .filter_map(|entry| {
            let hits: Vec<f64> = wanted
                .iter()
                .filter_map(|word| {
                    entry
                        .weights
                        .get(word)
                        .map(|weight| weight * rarity[word.as_str()])
                })
                .collect();
            let score = hits.iter().sum::<f64>() * (hits.len() as f64).sqrt();
            (score > 0.0).then_some((score, entry.tool))
        })
        .collect();
    found.sort_by(|a, b| b.0.total_cmp(&a.0).then_with(|| a.1.name.cmp(&b.1.name)));
    let least = found.first().map_or(0.0, |first| first.0 * KEEP_SHARE);
    found.retain(|(score, _)| *score >= least);
    found.truncate(MAX_FOUND);
    found
}

pub fn strong(score: f64) -> bool {
    score >= 4.5
}

pub fn matching_tools<'a>(catalog: &'a [ToolSpec], query: &str) -> Vec<&'a ToolSpec> {
    let name = query.trim().to_ascii_lowercase();
    let mut found: Vec<&ToolSpec> = catalog
        .iter()
        .filter(|tool| name.len() >= 3 && tool.name.to_ascii_lowercase().starts_with(&name))
        .collect();
    found.sort_by_key(|tool| (tool.name.len(), &tool.name));
    let mut asked = wanted(query);
    if asked.is_empty() {
        asked = words(query).map(|word| stem(&word)).collect();
    }
    for (_, tool) in rank(catalog, &asked) {
        if !found.iter().any(|known| known.name == tool.name) {
            found.push(tool);
        }
    }
    found.truncate(MAX_FOUND);
    found
}
