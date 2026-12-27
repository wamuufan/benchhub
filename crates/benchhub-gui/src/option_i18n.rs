//! Turkish texts for the benchmark options declared in `benchmarks/*.toml`.
//!
//! The manifests carry the English texts, which double as lookup keys here. Texts without an entry
//! (custom manifests, proper names) are shown unchanged.

use crate::i18n::Language;

/// Translates an option label, help text, choice label or unit.
pub fn option_text(lang: Language, text: &str) -> &str {
    match lang {
        Language::En => text,
        Language::Tr => turkish(text).unwrap_or(text),
    }
}

fn turkish(text: &str) -> Option<&'static str> {
    Some(match text {
        // Shared by several benchmarks
        "Automatic" => "Otomatik",
        "Off" => "Kapalı",
        "On" => "Açık",
        "None" => "Yok",
        "Low" => "Düşük",
        "Medium" => "Orta",
        "High" => "Yüksek",
        "Extreme" => "Aşırı",
        "Custom" => "Özel",
        "Standard" => "Standart",
        "Threads" => "İş parçacığı sayısı",
        "Empty uses every CPU thread." => "Boş bırakılırsa tüm işlemci iş parçacıkları kullanılır.",
        "Resolution" => "Çözünürlük",
        "Fullscreen" => "Tam ekran",
        "Preset" => "Ön ayar",
        "Scene" => "Sahne",
        "s" => "sn",

        // 7-Zip
        "Dictionary size" => "Sözlük boyutu",
        "Larger dictionaries need more RAM and stress the memory system." => {
            "Büyük sözlükler daha çok RAM ister ve belleği daha fazla zorlar."
        }
        "Compression method" => "Sıkıştırma yöntemi",
        "LZMA (default)" => "LZMA (varsayılan)",
        "Passes" => "Tekrar sayısı",
        "Number of times the benchmark is repeated and averaged." => {
            "Testin kaç kez tekrarlanıp ortalamasının alınacağı."
        }
        "Compression level" => "Sıkıştırma seviyesi",
        "Minimum time per step" => "Adım başına en az süre",
        "Large memory pages" => "Büyük bellek sayfaları",
        "Only has an effect when huge pages are enabled on the system." => {
            "Yalnızca sistemde büyük sayfalar (huge pages) etkinse işe yarar."
        }

        // Blender
        "A missing scene is downloaded before the first run." => {
            "Eksik sahne ilk çalıştırmadan önce indirilir."
        }
        "Render device" => "Render aygıtı",
        "Automatic uses OptiX with the discrete NVIDIA GPU mode and the CPU otherwise." => {
            "Otomatik seçenek, harici NVIDIA GPU modunda OptiX'i, diğer durumlarda işlemciyi kullanır."
        }

        // C-Ray
        "Sphere fractal (heavy)" => "Küre fraktalı (ağır)",
        "Three spheres (light)" => "Üç küre (hafif)",
        "Rays per pixel" => "Piksel başına ışın",
        "Render time grows in proportion to this value." => {
            "Render süresi bu değerle doğru orantılı artar."
        }
        "C-Ray uses a single thread when this is empty." => {
            "Boş bırakılırsa C-Ray tek iş parçacığı kullanır."
        }

        // FFmpeg
        "Codec" => "Kodlayıcı",
        "Only encoders contained in the downloaded FFmpeg build are listed; it has no GPU encoders." => {
            "Yalnızca indirilen FFmpeg paketinde bulunan kodlayıcılar listelenir; pakette GPU kodlayıcısı yoktur."
        }
        "FFV1 (lossless)" => "FFV1 (kayıpsız)",
        "MPEG-4 (native)" => "MPEG-4 (yerleşik)",
        "Slower presets compress better and load the CPU for longer." => {
            "Yavaş ön ayarlar daha iyi sıkıştırır ve işlemciyi daha uzun süre yükler."
        }
        "Quality mode" => "Kalite modu",
        "Good" => "İyi",
        "Best (very slow)" => "En iyi (çok yavaş)",
        "Real time" => "Gerçek zamanlı",
        "Encoder speed" => "Kodlayıcı hızı",
        "Higher is faster with lower quality." => "Yüksek değer daha hızlı ama daha düşük kalitelidir.",
        "ProRes profile" => "ProRes profili",
        "Quality (CRF)" => "Kalite (CRF)",
        "Quality (quantizer)" => "Kalite (niceleyici)",
        "Lower means higher quality and more work." => {
            "Düşük değer daha yüksek kalite ve daha fazla iş yükü demektir."
        }
        "Frame rate" => "Kare hızı",
        "Clip length" => "Video uzunluğu",
        "Empty lets the encoder decide." => "Boş bırakılırsa kodlayıcı karar verir.",
        "Test pattern" => "Test görüntüsü",
        "Moving test chart" => "Hareketli test kartı",
        "Color bars (static)" => "Renk çubukları (durağan)",
        "Moving gradients" => "Hareketli renk geçişleri",
        "Mandelbrot zoom (complex)" => "Mandelbrot yakınlaştırma (karmaşık)",
        "Game of Life (noisy)" => "Yaşam Oyunu (gürültülü)",
        "Pixel format" => "Piksel biçimi",
        "H.264 profile" => "H.264 profili",
        "Tuning" => "İnce ayar",
        "Film" => "Film",
        "Animation" => "Animasyon",
        "Film grain" => "Film greni",
        "Still image" => "Durağan görüntü",
        "Fast decoding" => "Hızlı çözme",
        "Zero latency" => "Sıfır gecikme",
        "Row-based multithreading" => "Satır tabanlı çoklu iş parçacığı",
        "Keyframe interval" => "Anahtar kare aralığı",

        // FIO
        "Test directory" => "Test dizini",
        "Selects the drive to measure. Empty uses the benchmark's own folder; the test file is removed afterwards." => {
            "Ölçülecek sürücüyü belirler. Boş bırakılırsa testin kendi klasörü kullanılır; test dosyası sonunda silinir."
        }
        "Access pattern" => "Erişim düzeni",
        "Sequential read" => "Sıralı okuma",
        "Sequential write" => "Sıralı yazma",
        "Sequential mixed" => "Sıralı karma",
        "Random read" => "Rastgele okuma",
        "Random write" => "Rastgele yazma",
        "Random mixed" => "Rastgele karma",
        "Share of reads" => "Okuma oranı",
        "The score of mixed runs is the combined bandwidth." => {
            "Karma testlerin skoru okuma ve yazmanın toplam bant genişliğidir."
        }
        "Block size" => "Blok boyutu",
        "Test file size" => "Test dosyası boyutu",
        "Run time" => "Çalışma süresi",
        "I/O engine" => "G/Ç motoru",
        "Queue depth" => "Kuyruk derinliği",
        "Requests kept in flight by each job." => "Her işin aynı anda beklettiği istek sayısı.",
        "Parallel jobs" => "Paralel iş sayısı",
        "Bypass the page cache" => "Sayfa önbelleğini atla",
        "When disabled the result mostly reflects RAM speed." => {
            "Kapatılırsa sonuç çoğunlukla RAM hızını gösterir."
        }
        "Warm-up time" => "Isınma süresi",
        "Time before measuring starts, so that caches settle." => {
            "Önbelleklerin oturması için ölçümden önce geçen süre."
        }
        "fsync every N writes" => "Her N yazmada fsync",
        "fdatasync every N writes" => "Her N yazmada fdatasync",
        "fsync at the end" => "Sonda fsync",
        "Random distribution" => "Rastgele dağılım",
        "Uniform" => "Tekdüze",
        "Zipf (hot spots)" => "Zipf (yoğun bölgeler)",
        "Pareto (hot spots)" => "Pareto (yoğun bölgeler)",
        "Normal" => "Normal",
        "Allow repeated random blocks" => "Rastgele blokların tekrarına izin ver",
        "New random data for every write" => "Her yazmada yeni rastgele veri",
        "Prevents drives from compressing or deduplicating the test data." => {
            "Sürücünün test verisini sıkıştırmasını veya tekilleştirmesini önler."
        }
        "Compressible share of the data" => "Verinin sıkıştırılabilir oranı",
        "Use threads instead of processes" => "Süreç yerine iş parçacığı kullan",

        // FurMark
        "Anti-aliasing (MSAA)" => "Kenar yumuşatma (MSAA)",
        "Vertical sync" => "Dikey eşitleme (VSync)",
        "Limits the frame rate to the display and lowers the GPU load." => {
            "Kare hızını ekranla sınırlar ve GPU yükünü düşürür."
        }
        "Video memory to fill" => "Doldurulacak ekran belleği",
        "Artifact scanner" => "Görüntü bozulması taraması",
        "Checks the rendered image for errors caused by an unstable GPU." => {
            "Kararsız GPU'dan kaynaklanan görüntü hatalarını arar."
        }
        "Artifact scan interval" => "Tarama aralığı",
        "GPU index" => "GPU sıra numarası",
        "Overrides automatic GPU selection on systems with several GPUs." => {
            "Birden fazla GPU'lu sistemlerde otomatik GPU seçimini geçersiz kılar."
        }
        "Background image" => "Arka plan görseli",
        "Fur texture" => "Kürk dokusu",
        "Compressed textures (DXT5)" => "Sıkıştırılmış dokular (DXT5)",
        "Disable FurMark's GPU monitoring" => "FurMark'ın GPU izlemesini kapat",

        // Geekbench
        "Test" => "Test",
        "The result is uploaded to Geekbench Browser because the free edition only shows the score there." => {
            "Ücretsiz sürüm skoru yalnızca Geekbench Browser'da gösterdiği için sonuç oraya yüklenir."
        }
        "CPU (single-core and multi-core)" => "İşlemci (tek ve çok çekirdek)",
        "GPU compute (Vulkan)" => "GPU hesaplama (Vulkan)",
        "GPU compute (OpenCL)" => "GPU hesaplama (OpenCL)",
        "GPU device index" => "GPU aygıt numarası",
        "OpenCL platform index" => "OpenCL platform numarası",

        // GravityMark
        "Number of asteroids" => "Asteroit sayısı",
        "Scores are only comparable between runs with the same count." => {
            "Skorlar yalnızca aynı sayıyla yapılan testler arasında karşılaştırılabilir."
        }
        "Ray tracing" => "Işın izleme",
        "Requires a GPU with hardware ray tracing." => {
            "Donanımsal ışın izleme destekli bir GPU gerekir."
        }
        "Temporal anti-aliasing" => "Zamansal kenar yumuşatma",
        "Show GPU sensors" => "GPU sensörlerini göster",
        "Show frame rate" => "Kare hızını göster",
        "Show system information" => "Sistem bilgisini göster",

        // llama-bench
        "Empty uses the number of physical cores." => {
            "Boş bırakılırsa fiziksel çekirdek sayısı kullanılır."
        }
        "Prompt tokens" => "İstem token sayısı",
        "Generated tokens" => "Üretilen token sayısı",
        "The score is the generation speed." => "Skor, token üretme hızıdır.",
        "Repetitions" => "Tekrar sayısı",
        "Context already filled" => "Önceden doldurulmuş bağlam",
        "Tokens placed in the context before measuring; longer contexts are slower." => {
            "Ölçümden önce bağlama yerleştirilen token sayısı; uzun bağlam daha yavaştır."
        }
        "Batch size" => "Yığın boyutu",
        "Physical batch size" => "Fiziksel yığın boyutu",
        "Flash attention" => "Flash attention",
        "KV cache type (keys)" => "KV önbellek türü (anahtarlar)",
        "KV cache type (values)" => "KV önbellek türü (değerler)",
        "f16 (default)" => "f16 (varsayılan)",
        "Model loading" => "Model yükleme",
        "Read into RAM" => "RAM'e oku",
        "Memory-mapped" => "Bellek eşlemeli",
        "Locked in RAM" => "RAM'e kilitli",
        "Direct I/O" => "Doğrudan G/Ç",
        "NUMA mode" => "NUMA modu",
        "Distribute across nodes" => "Düğümlere dağıt",
        "Stay on one node" => "Tek düğümde kal",
        "Follow numactl" => "numactl ayarını izle",
        "Thread polling level" => "İş parçacığı yoklama düzeyi",
        "0 lets idle threads sleep, 100 keeps them spinning." => {
            "0 boştaki iş parçacıklarını uyutur, 100 sürekli etkin tutar."
        }
        "Pause between tests" => "Testler arası bekleme",
        "Skip the warm-up run" => "Isınma turunu atla",

        // STREAM
        "Array size" => "Dizi boyutu",
        "Elements per array. Three arrays of 8 bytes per element are used; they should be far larger than the CPU cache. Changes rebuild STREAM with gcc." => {
            "Dizi başına eleman sayısı. Eleman başına 8 baytlık üç dizi kullanılır; işlemci önbelleğinden çok daha büyük olmalıdır. Değişiklikte STREAM gcc ile yeniden derlenir."
        }
        "Iterations" => "Yineleme sayısı",
        "The best iteration counts. Changes rebuild STREAM with gcc." => {
            "En iyi yineleme sonucu geçerlidir. Değişiklikte STREAM gcc ile yeniden derlenir."
        }
        "Data type" => "Veri türü",
        "Array offset" => "Dizi kaydırması",
        "Extra elements between the arrays. Changes rebuild STREAM with gcc." => {
            "Diziler arasına eklenen eleman sayısı. Değişiklikte STREAM gcc ile yeniden derlenir."
        }
        "Thread binding" => "İş parçacığı bağlama",
        "Spread out" => "Yayılmış",
        "Close together" => "Birbirine yakın",
        "Thread placement" => "İş parçacığı yerleşimi",
        "Physical cores" => "Fiziksel çekirdekler",
        "Hardware threads" => "Donanım iş parçacıkları",
        "CPU sockets" => "İşlemci soketleri",

        // Unigine Superposition
        "Scores are only comparable within the same preset." => {
            "Skorlar yalnızca aynı ön ayar içinde karşılaştırılabilir."
        }
        "720p Low" => "720p Düşük",
        "1080p Medium" => "1080p Orta",
        "1080p High" => "1080p Yüksek",
        "1080p Extreme" => "1080p Aşırı",
        "4K Optimized" => "4K Optimize",
        "8K Optimized" => "8K Optimize",
        "Use the Custom preset to combine a free resolution with the quality settings below." => {
            "Serbest çözünürlüğü aşağıdaki kalite ayarlarıyla birlikte kullanmak için Özel ön ayarını seçin."
        }
        "Shader quality" => "Gölgelendirici kalitesi",
        "Texture quality" => "Doku kalitesi",
        "Depth of field" => "Alan derinliği",
        "Motion blur" => "Hareket bulanıklığı",

        // y-cruncher
        "Constant" => "Sabit",
        "Pi" => "Pi",
        "e (Euler's number)" => "e (Euler sayısı)",
        "Square root of 2" => "2'nin karekökü",
        "Golden ratio" => "Altın oran",
        "Logarithm of 2" => "2'nin logaritması",
        "Zeta(3) (Apery's constant)" => "Zeta(3) (Apery sabiti)",
        "Catalan's constant" => "Catalan sabiti",
        "Lemniscate constant" => "Lemniskat sabiti",
        "Euler-Mascheroni constant (slow)" => "Euler-Mascheroni sabiti (yavaş)",
        "Decimal digits" => "Basamak sayısı",
        "Every doubling roughly doubles run time and memory use." => {
            "Her iki katına çıkışta süre ve bellek kullanımı da yaklaşık iki katına çıkar."
        }
        "25 million" => "25 milyon",
        "50 million" => "50 milyon",
        "100 million" => "100 milyon",
        "250 million" => "250 milyon",
        "500 million" => "500 milyon",
        "1 billion" => "1 milyar",
        "2.5 billion" => "2,5 milyar",
        "5 billion" => "5 milyar",
        "10 billion" => "10 milyar",
        "Use SMT / Hyper-Threading" => "SMT / Hyper-Threading kullan",
        "Parallel framework" => "Paralelleştirme altyapısı",
        "None (single-threaded)" => "Yok (tek iş parçacığı)",
        "Thread spawn" => "Doğrudan iş parçacığı",
        "C++ async" => "C++ async",
        "Task queue" => "Görev kuyruğu",
        "Push pool" => "Push havuzu",
        "Memory allocator" => "Bellek ayırıcı",
        "NUMA interleave" => "NUMA serpiştirme",
        "Process priority" => "Süreç önceliği",

        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use benchhub_types::{BenchmarkProfile, OptionKind};
    use std::path::Path;

    /// Product names and technical terms that read the same in Turkish.
    const SAME_IN_TURKISH: &[&str] = &[
        "Monster",
        "Junkshop",
        "Classroom",
        "NVIDIA OptiX",
        "NVIDIA CUDA",
        "AMD HIP",
        "Intel oneAPI",
        "H.264 (x264)",
        "H.265 / HEVC (x265)",
        "VP9 (libvpx)",
        "AV1 (libaom)",
        "ProRes",
        "MPEG-4 (Xvid)",
        "Proxy",
        "LT",
        "HQ",
        "Baseline",
        "Main",
        "8-bit 4:2:0",
        "10-bit 4:2:0",
        "sync (read/write)",
        "psync (pread/pwrite)",
        "pvsync2 (preadv2/pwritev2)",
        "64-bit (double)",
        "32-bit (float)",
        "2x",
        "4x",
        "8x",
        "fps",
        "%",
        "MB",
    ];

    #[test]
    fn every_manifest_text_has_a_turkish_translation() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../benchmarks");
        let mut missing = Vec::new();
        for entry in std::fs::read_dir(dir).unwrap() {
            let text = std::fs::read_to_string(entry.unwrap().path()).unwrap();
            let profile: BenchmarkProfile = toml::from_str(&text).unwrap();
            for option in &profile.options {
                if option.kind == OptionKind::Hidden {
                    continue;
                }
                let labels = option.choices.iter().filter_map(|c| c.label.as_ref());
                let texts = [&option.label]
                    .into_iter()
                    .chain(&option.help)
                    .chain(&option.unit)
                    .chain(labels);
                for text in texts {
                    let is_size = text
                        .strip_suffix(" KB")
                        .or(text.strip_suffix(" MB"))
                        .or(text.strip_suffix(" GB"))
                        .is_some_and(|number| number.parse::<u32>().is_ok());
                    if !is_size
                        && !SAME_IN_TURKISH.contains(&text.as_str())
                        && turkish(text).is_none()
                    {
                        missing.push(format!("{}.{}: {text}", profile.id, option.id));
                    }
                }
            }
        }
        assert!(missing.is_empty(), "{missing:#?}");
    }
}
