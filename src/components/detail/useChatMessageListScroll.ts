import { useCallback, useEffect, useRef, type UIEvent } from "react";
import type { ChatTranscriptProps } from "./ChatMessageList";

export function useChatMessageListScroll({
  streamingBlocks,
  streamingResult,
  busy,
  turns,
}: Pick<ChatTranscriptProps, "streamingBlocks" | "streamingResult" | "busy" | "turns">) {
  const scrollRef = useRef<HTMLDivElement>(null);
  const stickRef = useRef(true);

  const scrollToLatest = useCallback(() => {
    stickRef.current = true;
    if (scrollRef.current) {
      scrollRef.current.scrollTop = scrollRef.current.scrollHeight;
    }
  }, []);

  useEffect(() => {
    if (stickRef.current) scrollToLatest();
  }, [streamingBlocks, streamingResult, busy, scrollToLatest]);

  useEffect(() => {
    scrollToLatest();
  }, [turns, scrollToLatest]);

  function onScroll(event: UIEvent<HTMLDivElement>) {
    const el = event.currentTarget;
    stickRef.current = el.scrollHeight - el.scrollTop - el.clientHeight < 24;
  }

  return { scrollRef, onScroll, scrollToLatest };
}
