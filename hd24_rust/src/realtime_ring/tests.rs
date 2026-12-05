use super::{FrameRing, FrameRingConsumer, FrameRingProducer};

fn assert_send<T: Send>() {}

#[test]
fn ring_rejects_zero_capacity() {
    assert!(FrameRing::<i32>::try_new(0, 0).is_none());
}

#[test]
fn ring_starts_empty_and_counts_underrun() {
    let ring = FrameRing::<i32>::try_new(3, -1).unwrap();
    assert_eq!(ring.capacity(), 4);
    assert_eq!(ring.len(), 0);
    assert!(ring.is_empty());

    let (producer, mut consumer) = ring.split();
    assert_eq!(consumer.try_pop(), None);
    assert_eq!(consumer.stats().underruns, 1);
    assert_eq!(producer.stats().underruns, 1);
}

#[test]
fn ring_pushes_and_pops_in_fifo_order() {
    let (mut producer, mut consumer) = FrameRing::<i32>::try_new(3, -1).unwrap().split();

    assert_eq!(producer.try_push(10), Ok(()));
    assert_eq!(producer.try_push(20), Ok(()));
    assert_eq!(producer.try_push(30), Ok(()));

    assert_eq!(consumer.try_pop(), Some(10));
    assert_eq!(consumer.try_pop(), Some(20));
    assert_eq!(consumer.try_pop(), Some(30));

    let stats = consumer.stats();
    assert_eq!(stats.used, 0);
    assert_eq!(stats.overruns, 0);
    assert_eq!(stats.underruns, 0);
}

#[test]
fn ring_rejects_push_when_full_and_counts_overrun() {
    let (mut producer, mut consumer) = FrameRing::<i32>::try_new(2, -1).unwrap().split();

    assert_eq!(producer.try_push(1), Ok(()));
    assert_eq!(producer.try_push(2), Ok(()));
    assert_eq!(producer.try_push(3), Err(3));

    let stats = producer.stats();
    assert_eq!(stats.capacity, 2);
    assert_eq!(stats.used, 2);
    assert_eq!(stats.overruns, 1);

    assert_eq!(consumer.try_pop(), Some(1));
    assert_eq!(consumer.try_pop(), Some(2));
    assert_eq!(producer.try_push(3), Ok(()));
    assert_eq!(consumer.try_pop(), Some(3));
}

#[test]
fn ring_wraps_without_losing_values() {
    let (mut producer, mut consumer) = FrameRing::<i32>::try_new(4, -1).unwrap().split();

    for value in 1..=4 {
        assert_eq!(producer.try_push(value), Ok(()));
    }
    for value in 1..=4 {
        assert_eq!(consumer.try_pop(), Some(value));
    }
    for value in 5..=8 {
        assert_eq!(producer.try_push(value), Ok(()));
    }
    for value in 5..=8 {
        assert_eq!(consumer.try_pop(), Some(value));
    }

    assert_eq!(consumer.stats().overruns, 0);
    assert_eq!(consumer.stats().underruns, 0);
}

#[test]
fn ring_stats_snapshot_is_shared_between_halves() {
    let (mut producer, mut consumer) = FrameRing::<i32>::try_new(4, -1).unwrap().split();

    assert_eq!(producer.try_push(7), Ok(()));
    assert_eq!(consumer.try_pop(), Some(7));
    assert_eq!(consumer.try_pop(), None);

    let producer_stats = producer.stats();
    let consumer_stats = consumer.stats();
    assert_eq!(producer_stats, consumer_stats);
    assert_eq!(producer_stats.used, 0);
    assert_eq!(producer_stats.overruns, 0);
    assert_eq!(producer_stats.underruns, 1);
}

#[test]
fn ring_halves_can_move_between_threads() {
    assert_send::<FrameRingProducer<i32>>();
    assert_send::<FrameRingConsumer<i32>>();

    let (mut producer, mut consumer) = FrameRing::<i32>::try_new(2, -1).unwrap().split();
    let writer = std::thread::spawn(move || {
        assert_eq!(producer.try_push(42), Ok(()));
        producer
    });
    producer = writer.join().unwrap();

    let reader = std::thread::spawn(move || {
        let value = consumer.try_pop();
        (consumer, value)
    });
    let (restored_consumer, value) = reader.join().unwrap();

    assert_eq!(value, Some(42));
    assert_eq!(producer.stats().used, 0);
    assert_eq!(restored_consumer.stats().used, 0);
}
