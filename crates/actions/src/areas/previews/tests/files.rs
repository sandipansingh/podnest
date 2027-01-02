use podnest_db::kinds::VolumeKind;

use super::*;
use crate::areas::volumes::{
    self, ChangeVolume, CreateFile, CreateVolume, DeleteVolume, WriteConfigFile, file_content,
};

const PLACE: &str = "/app/config.yml";

impl Shop {
    async fn file(&self, service_id: &str, name: &str, path: &str, text: &str) -> String {
        self.act(CreateFile::new(service_id, name, path, Secret::from(text))).await.id
    }

    async fn rewrite(&self, service_id: &str, id: &str, text: &str) {
        let (service_id, id) = (service_id.to_owned(), id.to_owned());
        self.act(WriteConfigFile { service_id, id, content: Secret::from(text) }).await;
    }

    async fn remove(&self, service_id: &str, id: &str) {
        self.act(DeleteVolume { service_id: service_id.into(), id: id.into() }).await;
    }

    /// The ID, place and text of each file of a service, by place. Fails if it has anything else.
    async fn files(&self, service_id: &str) -> Vec<(String, String, String)> {
        let mut all = Vec::new();
        for row in volumes::of(self.cx.db.read(), service_id).await.unwrap() {
            assert_eq!(row.kind, VolumeKind::File, "live data");
            let text = file_content(&self.cx, self.cx.db.read(), &row.id).await.unwrap();
            all.push((row.id, row.mount_path, text.expose().to_owned()));
        }
        all.sort_by(|a, b| a.1.cmp(&b.1));
        all
    }

    async fn texts(&self, service_id: &str) -> Vec<(String, String)> {
        self.files(service_id).await.into_iter().map(|(_, path, text)| (path, text)).collect()
    }
}

#[tokio::test]
async fn a_preview_has_the_config_files_of_its_app() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let own = shop.file(&shop.app, "config", PLACE, "color: red").await;
        shop.act(CreateVolume::new(&shop.app, "data", "/data")).await;
        shop.hear(&pull(ONE)).await;
        let copy = shop.one().await.1.copy_id;
        let [(id, ..)] = shop.files(&copy).await.try_into().unwrap();
        assert_ne!(id, own, "both would write the same one");
        assert_eq!(shop.texts(&copy).await, pairs(&[(PLACE, "color: red")]));

        // Each push brings what has changed.
        shop.rewrite(&shop.app, &own, "color: blue").await;
        let change = ChangeVolume {
            owner: None,
            service_id: shop.app.clone(),
            id: own.clone(),
            name: None,
            mount_path: Some("/app/new.yml".into()),
        };
        shop.act(change).await;
        let second = shop.file(&shop.app, "second", PLACE, "two").await;
        assert_eq!(shop.texts(&copy).await, pairs(&[(PLACE, "color: red")]));
        shop.hear(&pull(TWO)).await;
        let now = pairs(&[(PLACE, "two"), ("/app/new.yml", "color: blue")]);
        assert_eq!(shop.texts(&copy).await, now);
        assert!(shop.files(&copy).await.iter().any(|(same, ..)| *same == id));

        shop.remove(&shop.app, &second).await;
        shop.hear(&pull(ONE)).await;
        assert_eq!(shop.texts(&copy).await, pairs(&[("/app/new.yml", "color: blue")]));
        // The app keeps its own.
        let own = volumes::of(shop.cx.db.read(), &shop.app).await.unwrap();
        assert_eq!(own.iter().filter(|row| row.kind == VolumeKind::File).count(), 1);

        // They come back with the preview, but not what was removed before.
        shop.team.clock.advance(std::time::Duration::from_secs(1));
        shop.hear(&Pull { open: false, ..pull(ONE) }).await;
        assert!(shop.files(&copy).await.is_empty());
        shop.hear(&pull(ONE)).await;
        assert_eq!(shop.texts(&copy).await, pairs(&[("/app/new.yml", "color: blue")]));
    })
    .await;
}

#[tokio::test]
async fn what_a_person_did_to_a_file_of_a_preview_stays() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let own = shop.file(&shop.app, "a", "/a", "app").await;
        shop.file(&shop.app, "b", "/b", "app").await;
        shop.hear(&pull(ONE)).await;
        let copy = shop.one().await.1.copy_id;
        let [a, b] = shop.files(&copy).await.try_into().unwrap();
        shop.rewrite(&copy, &a.0, "preview").await;
        shop.remove(&copy, &b.0).await;
        shop.file(&copy, "own", "/c", "preview").await;

        shop.rewrite(&shop.app, &own, "app two").await;
        shop.file(&shop.app, "c", "/c", "app").await;
        for commit in [TWO, ONE] {
            shop.hear(&pull(commit)).await;
            let expected = pairs(&[("/a", "preview"), ("/c", "preview")]);
            assert_eq!(shop.texts(&copy).await, expected);
        }
    })
    .await;
}

#[tokio::test]
async fn a_fork_gets_no_config_files() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        shop.file(&shop.app, "config", PLACE, "password: hunter2").await;
        shop.hear(&fork(ONE)).await;
        let (row, details, _) = shop.one().await;
        shop.act(approve(&row.id, ONE)).await;
        shop.hear(&fork(TWO)).await;
        assert!(shop.files(&details.copy_id).await.is_empty());
    })
    .await;
}

#[tokio::test]
async fn a_preview_with_hidden_data_gets_no_config_files() {
    both(|db| async move {
        let (shop, _) = Shop::with_data(db).await;
        shop.file(&shop.app, "config", PLACE, "password: hunter2").await;
        for commit in [ONE, TWO] {
            shop.hear(&pull(commit)).await;
            assert!(shop.files(&shop.one().await.1.copy_id).await.is_empty());
        }
    })
    .await;
}
