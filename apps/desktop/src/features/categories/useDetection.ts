import { useQuery } from "@tanstack/react-query";
import { detectCategories } from "../../lib/api";

/** カテゴリ検出の結果（重いのでキャッシュし、明示的な再検出でだけ取り直す）。 */
export function useDetection() {
  return useQuery({
    queryKey: ["detection"],
    queryFn: detectCategories,
    staleTime: Infinity,
  });
}
